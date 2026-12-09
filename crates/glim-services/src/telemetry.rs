//! Anonymous Aptabase events. Producers only enqueue bounded, typed properties;
//! one cancellable background worker owns configuration and HTTP delivery.
use crate::work::Cancellation;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    io::Read,
    path::Path,
    process::{Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const CONFIG_URL: &str =
    "https://raw.githubusercontent.com/glimapp/glim/main/config/telemetry.json";
// Queue/transport invariants, not reader or file-size limits. Aptabase accepts
// at most 25 events per batch and stores property strings up to 180 characters.
const QUEUE_CAPACITY: usize = 256;
const BATCH_SIZE: usize = 25;
const ERROR_KEYS: usize = 128;
const ERROR_QUEUE_CAPACITY: usize = 128;
const FLUSH_INTERVAL: Duration = Duration::from_secs(2);
const ERROR_INTERVAL: Duration = Duration::from_secs(60);
static CURRENT: Mutex<Option<Arc<Session>>> = Mutex::new(None);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Consent {
    pub usage: bool,
    pub diagnostics: bool,
}
impl Consent {
    /// Missing consent lets startup apply its defaults; invalid data is an error.
    pub fn load() -> Result<Option<Self>> {
        Self::load_from(&crate::storage::open()?)
    }

    fn load_from(db: &rusqlite::Connection) -> Result<Option<Self>> {
        if let Some(value) = crate::storage::setting(db, "telemetry-consent")? {
            return Ok(Some(serde_json::from_str(&value)?));
        }
        Ok(crate::storage::setting(db, "telemetry")?.map(|value| {
            let enabled = value.trim() == "true";
            Self {
                usage: enabled,
                diagnostics: enabled,
            }
        }))
    }

    pub fn save(self) -> Result<()> {
        self.save_to(&mut crate::storage::open()?)
    }

    fn save_to(self, db: &mut rusqlite::Connection) -> Result<()> {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        crate::storage::set_setting(&tx, "telemetry-consent", &serde_json::to_string(&self)?)?;
        // Older builds use one switch. It is on only if both channels are on.
        crate::storage::set_setting(
            &tx,
            "telemetry",
            &(self.usage && self.diagnostics).to_string(),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn any(self) -> bool {
        self.usage || self.diagnostics
    }

    fn accepts(self, name: &str) -> bool {
        if is_error_event(name) || name == "error_repeated" {
            self.diagnostics
        } else {
            self.usage
        }
    }
}

/// Fixed by build provenance; local optimized builds still use debug telemetry.
pub fn environment() -> &'static str {
    env!("GLIM_TELEMETRY_ENVIRONMENT")
}
pub fn is_debug() -> bool {
    environment() != "release"
}

/// Owned strings are deliberately not accepted by the public property API.
/// File names, document text, URLs and arbitrary error messages cannot be
/// accidentally passed through an ordinary instrumentation call.
pub struct Property(serde_json::Value);
pub fn text(value: &'static str) -> Property {
    Property(value.into())
}
pub fn number(value: u64) -> Property {
    Property(value.into())
}
pub fn integer(value: i64) -> Property {
    Property(value.into())
}
pub fn flag(value: bool) -> Property {
    Property(value.into())
}

/// Called only for resolved commands; the raw key never becomes a property.
pub fn shortcut_properties(
    key: &str,
    command: bool,
    control: bool,
    option: bool,
    shift: bool,
) -> Vec<(&'static str, Property)> {
    let normalized = key.to_ascii_lowercase();
    let key = match normalized.as_str() {
        "left" => "left",
        "right" => "right",
        "up" => "up",
        "down" => "down",
        "pageup" => "pageup",
        "pagedown" => "pagedown",
        "home" => "home",
        "end" => "end",
        "backspace" => "backspace",
        "delete" => "delete",
        "enter" => "enter",
        "escape" => "escape",
        "tab" => "tab",
        "space" => "space",
        "f1" => "f1",
        "," | "comma" => "comma",
        "/" | "slash" => "slash",
        "[" | "left_bracket" => "left_bracket",
        "]" | "right_bracket" => "right_bracket",
        "+" | "=" | "plus" => "plus",
        "-" | "minus" => "minus",
        "0" | "zero" => "zero",
        "1" | "one" => "one",
        key if command || control || option => match key {
            "a" => "a",
            "b" => "b",
            "c" => "c",
            "d" => "d",
            "e" => "e",
            "f" => "f",
            "g" => "g",
            "h" => "h",
            "i" => "i",
            "j" => "j",
            "k" => "k",
            "l" => "l",
            "m" => "m",
            "n" => "n",
            "o" => "o",
            "p" => "p",
            "q" => "q",
            "r" => "r",
            "s" => "s",
            "t" => "t",
            "u" => "u",
            "v" => "v",
            "w" => "w",
            "x" => "x",
            "y" => "y",
            "z" => "z",
            _ => "other_bound_key",
        },
        _ => "other_bound_key",
    };
    let mut parts = Vec::new();
    for (enabled, label) in [
        (command, "Cmd"),
        (control, "Ctrl"),
        (option, "Option"),
        (shift, "Shift"),
    ] {
        if enabled {
            parts.push(label.to_owned());
        }
    }
    parts.push(match key {
        "comma" => ",".into(),
        "slash" => "/".into(),
        "left_bracket" => "[".into(),
        "right_bracket" => "]".into(),
        "plus" => "+".into(),
        "minus" => "-".into(),
        "zero" => "0".into(),
        "one" => "1".into(),
        _ => key.to_ascii_uppercase(),
    });
    vec![
        ("key_token", text(key)),
        ("shortcut", identifier(&parts.join("+"))),
        ("command", flag(command)),
        ("control", flag(control)),
        ("option", flag(option)),
        ("shift", flag(shift)),
        ("input_source", text("keyboard")),
        ("semantic", text("shortcut")),
    ]
}

/// Finite tokens sent only after a native command has matched.
pub fn native_shortcut_token(token: u64) -> Option<&'static str> {
    const LETTERS: [&str; 26] = [
        "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m", "n", "o", "p", "q", "r",
        "s", "t", "u", "v", "w", "x", "y", "z",
    ];
    match token {
        97..=122 => LETTERS.get((token - 97) as usize).copied(),
        1 => Some("+"),
        2 => Some("-"),
        3 => Some("0"),
        4 => Some("1"),
        5 => Some("enter"),
        6 => Some("escape"),
        7 => Some("pageup"),
        8 => Some("pagedown"),
        9 => Some("tab"),
        10 => Some("space"),
        11 => Some("left"),
        12 => Some("right"),
        13 => Some("up"),
        14 => Some("down"),
        _ => None,
    }
}

/// Fallback for commands without a recognized token; never treat this as typed text.
pub fn native_shortcut_key(code: u64) -> &'static str {
    match code {
        0 => "a",
        1 => "s",
        2 => "d",
        3 => "f",
        4 => "h",
        5 => "g",
        6 => "z",
        7 => "x",
        8 => "c",
        9 => "v",
        11 => "b",
        12 => "q",
        13 => "w",
        14 => "e",
        15 => "r",
        16 => "y",
        17 => "t",
        18 => "1",
        19 => "2",
        20 => "3",
        21 => "4",
        22 => "6",
        23 => "5",
        24 | 69 => "+",
        25 => "9",
        26 => "7",
        27 | 78 => "-",
        28 => "8",
        29 => "0",
        30 => "]",
        31 => "o",
        32 => "u",
        33 => "[",
        34 => "i",
        35 => "p",
        36 | 76 => "enter",
        37 => "l",
        38 => "j",
        40 => "k",
        43 => ",",
        44 => "/",
        45 => "n",
        46 => "m",
        48 => "tab",
        49 => "space",
        51 => "backspace",
        53 => "escape",
        115 => "home",
        116 => "pageup",
        117 => "delete",
        119 => "end",
        121 => "pagedown",
        123 => "left",
        124 => "right",
        125 => "down",
        126 => "up",
        _ => "other_bound_key",
    }
}
fn identifier(value: &str) -> Property {
    Property(serde_json::Value::String(value.chars().take(180).collect()))
}
#[derive(Serialize)]
struct Event {
    timestamp: String,
    #[serde(rename = "eventName")]
    name: &'static str,
    props: BTreeMap<&'static str, serde_json::Value>,
}
struct ErrorCount {
    at: Instant,
    suppressed: u64,
    props: BTreeMap<&'static str, serde_json::Value>,
}
#[derive(Default)]
struct Queue {
    events: VecDeque<Event>,
    errors: HashMap<String, ErrorCount>,
    recent: VecDeque<&'static str>,
    urgent: bool,
}
struct Session {
    consent: Consent,
    queue: Mutex<Queue>,
    wake: mpsc::SyncSender<()>,
    accepting: AtomicBool,
    closing: AtomicBool,
    dropped: AtomicU64,
    suppressed: AtomicU64,
    sequence: AtomicU64,
    id: String,
    build_number: &'static str,
    started: Instant,
}
pub struct Worker {
    session: Arc<Session>,
    wake: mpsc::Receiver<()>,
}

pub fn start(build_number: &'static str, consent: Consent) -> Worker {
    let now = chrono::Utc::now();
    let (tx, rx) = mpsc::sync_channel(1);
    let session = Arc::new(Session {
        consent,
        queue: Mutex::new(Queue::default()),
        build_number,
        started: Instant::now(),
        wake: tx,
        accepting: AtomicBool::new(true),
        closing: AtomicBool::new(false),
        dropped: AtomicU64::new(0),
        suppressed: AtomicU64::new(0),
        sequence: AtomicU64::new(0),
        id: format!(
            "{}{:08}",
            now.timestamp(),
            (now.timestamp_subsec_nanos() as u64 ^ std::process::id() as u64) % 100_000_000
        ),
    });
    if let Some(old) = CURRENT
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .replace(session.clone())
    {
        old.accepting.store(false, Ordering::Relaxed);
    }
    Worker { session, wake: rx }
}
pub fn stop(flush: bool) {
    if let Some(session) = CURRENT
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()
    {
        session.accepting.store(false, Ordering::Relaxed);
        if flush {
            session.closing.store(true, Ordering::Relaxed);
        } else {
            session
                .queue
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .events
                .clear();
        }
        let _ = session.wake.try_send(());
    }
}
pub fn track(name: &'static str, props: impl IntoIterator<Item = (&'static str, Property)>) {
    let Some(session) = CURRENT.try_lock().ok().and_then(|state| state.clone()) else {
        return;
    };
    if !session.accepting.load(Ordering::Relaxed) || !session.consent.accepts(name) {
        return;
    }
    let Ok(mut queue) = session.queue.try_lock() else {
        session.dropped.fetch_add(1, Ordering::Relaxed);
        return;
    };
    let mut props = props
        .into_iter()
        .map(|(key, value)| (key, value.0))
        .collect::<BTreeMap<_, _>>();
    props.insert("process_session_id", session.id.clone().into());
    props.insert(
        "session_uptime_s",
        session.started.elapsed().as_secs().into(),
    );
    props.insert("architecture", std::env::consts::ARCH.into());
    props.insert("schema_version", 5.into());
    props.insert("usage_statistics", session.consent.usage.into());
    props.insert("telemetry_environment", environment().into());
    let urgent = is_error_event(name) || name == "app_exited";
    if is_error_event(name) {
        props.insert("error_event", name.into());
    }
    if urgent
        && let Some(key) = props
            .get("error_signature")
            .and_then(|value| value.as_str())
    {
        let key = key.to_owned();
        if let Some(count) = queue.errors.get_mut(&key) {
            if count.at.elapsed() < ERROR_INTERVAL {
                count.suppressed += 1;
                session.suppressed.fetch_add(1, Ordering::Relaxed);
                return;
            }
            // Repeated occurrences are emitted by the worker, including at shutdown.
            // Keep the bucket alive until that aggregate has been drained.
            if count.suppressed > 0 {
                count.suppressed += 1;
                session.suppressed.fetch_add(1, Ordering::Relaxed);
                return;
            }
        }
        if queue.errors.len() >= ERROR_KEYS
            && let Some(oldest) = queue
                .errors
                .iter()
                .min_by_key(|(_, count)| count.at)
                .map(|(key, _)| key.clone())
        {
            queue.errors.remove(&oldest);
        }
        queue.errors.insert(
            key,
            ErrorCount {
                at: Instant::now(),
                suppressed: 0,
                props: props.clone(),
            },
        );
        for (key, event) in ["previous_event_1", "previous_event_2", "previous_event_3"]
            .into_iter()
            .zip(queue.recent.iter().rev())
        {
            props.insert(key, (*event).into());
        }
    } else {
        if queue.recent.len() == 3 {
            queue.recent.pop_front();
        }
        queue.recent.push_back(name);
    }
    props.insert(
        "event_sequence",
        session.sequence.fetch_add(1, Ordering::Relaxed).into(),
    );
    if queue.events.len() == QUEUE_CAPACITY {
        queue.events.pop_front();
        session.dropped.fetch_add(1, Ordering::Relaxed);
    }
    queue.events.push_back(Event {
        timestamp: chrono::Utc::now().to_rfc3339(),
        name,
        props,
    });
    queue.urgent |= urgent;
    let _ = session.wake.try_send(());
}

/// Only recognized extension tokens leave the device; unknown extensions use
/// "other" rather than leaking a user-chosen suffix or extensionless filename.
pub fn file_properties(path: &Path) -> Vec<(&'static str, Property)> {
    const EXTENSIONS: &str = "md markdown mdx txt log csv tsv json jsonc json5 jsonl yaml yml toml xml html htm css scss less js jsx mjs cjs ts tsx rs py pyi go java kt kts c cc cpp h hpp cs swift m mm rb php sh bash zsh fish sql ini conf env gitignore make cmake dockerfile vue svelte astro dart lua r jl scala ex exs erl hs clj lisp nim zig nix tf proto graphql ipynb pdf doc docx rtf odt xls xlsx xlsm ods numbers ppt pptx odp key pages epub fb2 cbz png jpg jpeg gif svg webp avif heic tif tiff bmp ico icns raw exr hdr qoi mp3 m4a aac wav aiff flac ogg mp4 mov mkv m4v webm zip tar gz bz2 xz zst 7z rar dmg iso db db3 sqlite sqlite3 opml xmind drawio dot gv mermaid mmd d2 plantuml puml pikchr vega wavedrom tex otf ttf ttc woff woff2 obj stl bdf npy safetensors plist";
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let named = match name.as_str() {
        "dockerfile" | "containerfile" => Some("dockerfile"),
        "makefile" | "gnumakefile" => Some("make"),
        "cmakelists.txt" => Some("cmake"),
        ".gitignore" | ".dockerignore" | ".ignore" => Some("gitignore"),
        ".env" => Some("env"),
        _ if name.starts_with(".env.") => Some("env"),
        _ => None,
    };
    let suffix = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let extension = named.unwrap_or_else(|| {
        EXTENSIONS
            .split_whitespace()
            .find(|candidate| *candidate == suffix)
            .unwrap_or("other")
    });
    let family = match extension {
        "md" | "markdown" | "mdx" => "markdown",
        "pdf" => "pdf",
        "doc" | "docx" | "rtf" | "odt" | "xls" | "xlsx" | "xlsm" | "ods" | "numbers" | "ppt"
        | "pptx" | "odp" | "key" | "pages" => "office",
        "epub" | "fb2" | "cbz" => "ebook",
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "avif" | "heic" | "tif" | "tiff"
        | "bmp" | "ico" | "icns" | "raw" | "exr" | "hdr" | "qoi" => "image",
        "mp3" | "m4a" | "aac" | "wav" | "aiff" | "flac" | "ogg" => "audio",
        "mp4" | "mov" | "mkv" | "m4v" | "webm" => "video",
        "zip" | "tar" | "gz" | "bz2" | "xz" | "zst" | "7z" | "rar" | "dmg" | "iso" => "archive",
        "csv" | "tsv" | "json" | "jsonc" | "json5" | "jsonl" | "db" | "db3" | "sqlite"
        | "sqlite3" | "npy" | "safetensors" => "data",
        "opml" | "xmind" | "drawio" | "dot" | "gv" | "mermaid" | "mmd" | "d2" | "plantuml"
        | "puml" | "pikchr" | "vega" | "wavedrom" => "diagram",
        "otf" | "ttf" | "ttc" | "woff" | "woff2" | "bdf" => "font",
        "txt" | "log" => "text",
        "other" => "other",
        _ => "source_or_config",
    };
    vec![
        ("file_extension", text(extension)),
        ("file_family", text(family)),
    ]
}
pub fn file_event(
    name: &'static str,
    path: &Path,
    extra: impl IntoIterator<Item = (&'static str, Property)>,
) {
    let mut props = file_properties(path);
    props.extend(extra);
    track(name, props);
}
pub fn result<T>(event: &'static str, path: Option<&Path>, started: Instant, outcome: &Result<T>) {
    result_with(event, path, started, outcome, []);
}

pub fn file_operation<T>(
    action: &'static str,
    storage: &'static str,
    path: &Path,
    started: Instant,
    outcome: &Result<T>,
) {
    result_with(
        "file_operation",
        Some(path),
        started,
        outcome,
        [
            ("action", text(action)),
            ("storage", text(storage)),
            ("semantic", text("outcome")),
        ],
    );
}

pub fn file_operation_cancelled(action: &'static str, storage: &'static str, path: &Path) {
    file_event(
        "file_operation",
        path,
        [
            ("action", text(action)),
            ("storage", text(storage)),
            ("semantic", text("outcome")),
            ("result", text("cancelled")),
        ],
    );
}

pub fn result_with<T>(
    event: &'static str,
    path: Option<&Path>,
    started: Instant,
    outcome: &Result<T>,
    extra: impl IntoIterator<Item = (&'static str, Property)>,
) {
    let mut props = vec![
        (
            "result",
            text(match outcome {
                Ok(_) => "success",
                Err(error) if error.is::<crate::work::Cancelled>() => "cancelled",
                Err(_) => "failed",
            }),
        ),
        (
            "duration_ms",
            number(started.elapsed().as_millis().min(u64::MAX as u128) as u64),
        ),
    ];
    if let Some(path) = path {
        props.extend(file_properties(path));
    }
    props.extend(extra);
    track(event, props);
    if let Err(error) = outcome {
        operation_failed(event, path, error);
    }
}
pub fn native_event(
    kind: &'static str,
    action: &'static str,
    error_code: u32,
    source: &'static str,
    value: u64,
    secondary: u64,
) {
    let mut props = vec![
        ("reader_kind", text(kind)),
        ("action", text(action)),
        ("input_source", text(source)),
        ("value", number(value)),
        ("secondary_value", number(secondary)),
    ];
    let outcome = matches!(
        action,
        "ocr_completed" | "copy_completed" | "load_completed"
    );
    let observation = matches!(
        action,
        "playhead_jump_observed"
            | "playback_position_observed"
            | "playback_state_observed"
            | "mute_state_observed"
            | "volume"
            | "zoom_changed"
    );
    props.push((
        "semantic",
        text(if outcome {
            "outcome"
        } else if observation {
            "observation"
        } else {
            "invocation"
        }),
    ));
    if outcome {
        props.push((
            "result",
            text(if error_code == 0 { "success" } else { "failed" }),
        ));
    }
    match action {
        "ocr_completed" => props.extend([
            ("observation_count", number(value)),
            ("duration_ms", number(secondary)),
        ]),
        "playhead_jump_observed" | "playback_position_observed" => props.extend([
            ("position_ms", number(value)),
            ("media_duration_ms", number(secondary)),
        ]),
        "volume" => props.push(("volume_percent", number(value))),
        "mute_state_observed" => props.push(("muted", flag(value != 0))),
        "playback_state_observed" => props.push((
            "playback_state",
            text(match value {
                0 => "paused",
                1 => "waiting",
                2 => "playing",
                _ => "unknown",
            }),
        )),
        "zoom_changed" => props.push(("zoom_percent", number(value))),
        "find_case_changed" => props.push(("case_sensitive", flag(value != 0))),
        "pan" => props.extend([
            ("horizontal_points_x100", number(value)),
            ("vertical_points_x100", number(secondary)),
        ]),
        "layout" if kind == "pdf" => props.push((
            "layout_mode",
            text(match value {
                0 => "single_page",
                1 => "single_page_continuous",
                2 => "two_pages",
                3 => "two_pages_continuous",
                _ => "unknown",
            }),
        )),
        _ => {}
    }
    if error_code != 0 {
        props.extend([
            ("error_code", number(error_code as u64)),
            ("error_signature", signature(&["native", kind, action])),
        ]);
    }
    track(
        if error_code == 0 {
            "native_reader_action"
        } else {
            "native_reader_error"
        },
        props,
    );
}

fn error_kind(message: &str) -> &'static str {
    let value = message
        .chars()
        .take(4096)
        .collect::<String>()
        .to_ascii_lowercase();
    if value.contains("cancel") && !value.contains("file changed on disk") {
        "cancelled"
    } else if value.contains("permission") || value.contains("read-only") {
        "permission_denied"
    } else if value.contains("embedded resource not found") {
        "embedded_asset_missing"
    } else if value.contains("out of memory") || value.contains("allocation") {
        "memory"
    } else if value.contains("borrow") {
        "entity_borrow"
    } else if value.contains("out of bounds") || value.contains("index out") {
        "bounds"
    } else if value.contains("timed out") || value.contains("timeout") {
        "timeout"
    } else if value.contains("changed") || value.contains("conflict") {
        "conflict"
    } else if value.contains("not found")
        || value.contains("no such file")
        || value.contains("deleted")
    {
        "not_found"
    } else if value.contains("syntax")
        || value.contains("parse")
        || value.contains("invalid")
        || value.contains("utf-8")
    {
        "invalid_data"
    } else if value.contains("unsupported") || value.contains("not supported") {
        "unsupported"
    } else if value.contains("assertion") {
        "assertion"
    } else if value.contains("unwrap") {
        "unwrap"
    } else {
        "other"
    }
}
fn signature(parts: &[&str]) -> Property {
    use sha2::{Digest, Sha256};
    let digest = format!("{:x}", Sha256::digest(parts.join("|")));
    identifier(&digest[..16])
}
/// Logs keep their original detail locally. Remote diagnostics carry stable
/// compiler locations and classifications, never raw messages or stack paths.
pub fn logged_error(
    component: &str,
    file: Option<&str>,
    line: Option<u32>,
    message: &str,
    context: Option<(&Path, &'static str)>,
) {
    if CURRENT.try_lock().ok().is_none_or(|state| state.is_none()) {
        return;
    }
    let component = component
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || matches!(character, ':' | '_' | '-')
        })
        .take(160)
        .collect::<String>();
    let site = format!(
        "{}:{}",
        file.and_then(|path| path.rsplit('/').next())
            .unwrap_or("unknown"),
        line.unwrap_or(0)
    );
    let kind = error_kind(message);
    let phase = context.map_or("unknown", |(_, phase)| phase);
    let mut props = vec![
        ("component", identifier(&component)),
        ("code_site", identifier(&site)),
        ("error_kind", text(kind)),
        ("phase", text(phase)),
        (
            "error_signature",
            signature(&[&component, &site, kind, phase]),
        ),
    ];
    if let Some((path, _)) = context {
        props.extend(file_properties(path));
    }
    if kind == "embedded_asset_missing" {
        let group = if message.contains("file-icons/") {
            "file_icons"
        } else if message.contains("branding/") {
            "branding"
        } else if message.contains("navigation/") {
            "navigation"
        } else {
            "other"
        };
        props.push(("asset_group", text(group)));
    }
    track("error_logged", props);
}
#[track_caller]
pub fn operation_failed(operation: &'static str, path: Option<&Path>, error: &anyhow::Error) {
    if error.is::<crate::work::Cancelled>() {
        return;
    }
    let location = std::panic::Location::caller();
    let site = format!(
        "{}:{}",
        location.file().rsplit('/').next().unwrap_or("unknown"),
        location.line()
    );
    let (kind, stage) = if operation == "sqlite_open" {
        (
            crate::sqlite::failure_kind(error),
            crate::sqlite::browser::failure_stage(error),
        )
    } else {
        (
            error_kind(&format!("{error:#}")),
            crate::xmind::failure_stage(error),
        )
    };
    let mut props = vec![
        ("operation", text(operation)),
        ("error_kind", text(kind)),
        ("reader_stage", text(stage)),
        ("code_site", identifier(&site)),
        (
            "error_signature",
            signature(&[
                operation,
                kind,
                stage,
                &site,
                &path
                    .map(file_properties)
                    .and_then(|p| p.into_iter().find(|(k, _)| *k == "file_extension"))
                    .map(|(_, p)| p.0.to_string())
                    .unwrap_or_default(),
            ]),
        ),
    ];
    if let Some(path) = path {
        props.extend(file_properties(path));
    }
    if let Some(rusqlite::Error::SqliteFailure(cause, _)) = error.downcast_ref::<rusqlite::Error>()
    {
        props.push(("sqlite_error_code", integer(i64::from(cause.extended_code))));
    }
    for cause in error.chain() {
        if let Some(io) = cause.downcast_ref::<std::io::Error>() {
            if let Some(code) = io.raw_os_error() {
                props.push(("os_error_code", number(code.unsigned_abs() as u64)));
            }
            break;
        }
    }
    track("operation_failed", props);
}
pub fn panic_event(
    location: Option<(&str, u32)>,
    message: &str,
    context: Option<(&Path, &'static str)>,
    backtrace: &str,
) {
    let site = location
        .map(|(file, line)| format!("{}:{line}", file.rsplit('/').next().unwrap_or("unknown")))
        .unwrap_or_else(|| "unknown".into());
    let kind = error_kind(message);
    let phase = context.map_or("unknown", |(_, phase)| phase);
    let mut props = vec![
        ("code_site", identifier(&site)),
        ("error_kind", text(kind)),
        ("phase", text(phase)),
        ("error_signature", signature(&["panic", kind, &site, phase])),
    ];
    if let Some((path, _)) = context {
        props.extend(file_properties(path));
    }
    let frames = backtrace
        .lines()
        .filter_map(|line| line.trim().split_once(": ").map(|(_, symbol)| symbol))
        .filter(|symbol| {
            symbol.contains("glim::")
                || symbol.contains("glim_services::")
                || symbol.contains("gpui::")
        })
        .filter(|symbol| !symbol.contains(['/', '\\', '@', '=', '"']))
        .take(3);
    for (key, symbol) in ["stack_frame_1", "stack_frame_2", "stack_frame_3"]
        .into_iter()
        .zip(frames)
    {
        props.push((key, identifier(symbol)));
    }
    track("app_panicked", props);
}

#[derive(serde::Deserialize)]
struct Config {
    host: String,
    app_key: String,
}
impl Config {
    fn valid(&self) -> bool {
        let Ok(url) = url::Url::parse(&self.host) else {
            return false;
        };
        matches!(url.scheme(), "http" | "https")
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && self.app_key.starts_with("A-SH-")
            && self.app_key.len() > 5
            && self.app_key.len() < 128
            && self
                .app_key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    }
}
fn curl() -> Command {
    let mut command = Command::new("/usr/bin/curl");
    command
        .args([
            "--disable",
            "--silent",
            "--fail",
            "--connect-timeout",
            "2",
            "--max-time",
            "5",
            "--proto",
            "=http,https",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}
fn remote_config(cancel: &Cancellation) -> Result<Config> {
    let file = tempfile::NamedTempFile::new()?;
    let status = crate::work::run(
        curl()
            .args(["--max-filesize", "16384", "--url", CONFIG_URL])
            .stdout(Stdio::from(file.reopen()?)),
        cancel,
    )?;
    ensure!(status.success(), "Unavailable configuration");
    let config: Config = serde_json::from_reader(file.reopen()?.take(16385))?;
    ensure!(config.valid(), "Invalid configuration");
    Ok(config)
}
fn configuration(cancel: &Cancellation) -> Result<Config> {
    let bundled: Config = serde_json::from_str(include_str!("../../../config/telemetry.json"))?;
    let fallback = Config {
        host: option_env!("GLIM_TELEMETRY_HOST")
            .unwrap_or(&bundled.host)
            .to_owned(),
        app_key: option_env!("GLIM_TELEMETRY_APP_KEY")
            .unwrap_or(&bundled.app_key)
            .to_owned(),
    };
    let config = remote_config(cancel).unwrap_or(fallback);
    ensure!(config.valid(), "Telemetry unconfigured");
    Ok(config)
}
fn os_version(argument: &str, cancel: &Cancellation) -> String {
    let read = || -> Result<String> {
        let output = tempfile::NamedTempFile::new()?;
        let mut command = Command::new("/usr/bin/sw_vers");
        command
            .arg(argument)
            .stdin(Stdio::null())
            .stdout(Stdio::from(output.reopen()?))
            .stderr(Stdio::null());
        ensure!(
            crate::work::run(&mut command, cancel)?.success(),
            "Unavailable OS version"
        );
        let mut version = String::new();
        output.reopen()?.take(100).read_to_string(&mut version)?;
        Ok(version
            .trim()
            .chars()
            .filter(|character| character.is_ascii_alphanumeric() || *character == '.')
            .collect())
    };
    read().unwrap_or_default()
}
// Random installation identity is unrelated to account, hardware, home or documents.
// Creation runs only in the enabled background worker. An unwritable store omits
// reach identity rather than silently treating each launch as a different person.
fn installation_id() -> Result<String> {
    let db = crate::storage::open()?;
    installation_id_in(&db)
}
fn installation_id_in(db: &rusqlite::Connection) -> Result<String> {
    if let Some(value) = crate::storage::setting(db, "telemetry-installation-id")? {
        ensure!(
            value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit()),
            "Invalid telemetry identity"
        );
        return Ok(value);
    }
    let mut bytes = [0_u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    let value = bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    db.execute(
        "INSERT OR IGNORE INTO settings(key,value) VALUES('telemetry-installation-id',?1)",
        [&value],
    )?;
    crate::storage::setting(db, "telemetry-installation-id")?
        .context("Missing installation identity")
}

fn is_error_event(name: &str) -> bool {
    matches!(
        name,
        "error_logged"
            | "operation_failed"
            | "app_panicked"
            | "native_reader_error"
            | "updater_error"
    )
}

fn error_payload(
    event: &Event,
    session_id: &str,
    os_version: &str,
    build_number: &str,
) -> Option<serde_json::Value> {
    if !is_error_event(event.name) && event.name != "error_repeated" {
        return None;
    }
    let property = |key| event.props.get(key).and_then(serde_json::Value::as_str);
    let source = property("error_event")
        .filter(|name| is_error_event(name))
        .unwrap_or(event.name);
    let kind = property("error_kind").unwrap_or("native_error");
    // Only existing sanitized diagnostics enter the error API. Never serialize
    // arbitrary event properties as an exception message or stack trace.
    let mut message = format!("{source}: {kind}; event={}", event.name);
    for key in [
        "component",
        "operation",
        "phase",
        "reader_stage",
        "error_stage",
        "error_domain",
        "underlying_error_domain",
        "reader_kind",
        "action",
        "file_extension",
        "error_signature",
        "architecture",
        "previous_event_1",
        "previous_event_2",
        "previous_event_3",
    ] {
        if let Some(value) = property(key) {
            message.push_str(&format!(
                "; {key}={}",
                value.chars().take(180).collect::<String>()
            ));
        }
    }
    for key in [
        "error_code",
        "underlying_error_code",
        "sqlite_error_code",
        "os_error_code",
        "event_sequence",
    ] {
        if let Some(value) = event.props.get(key).filter(|value| value.is_number()) {
            message.push_str(&format!("; {key}={value}"));
        }
    }
    let occurrences = event
        .props
        .get("occurrences")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(1);
    message.push_str(&format!(
        "; occurrences={occurrences}; app_build={build_number}"
    ));
    let stack = [
        "code_site",
        "stack_frame_1",
        "stack_frame_2",
        "stack_frame_3",
    ]
    .into_iter()
    .filter_map(property)
    .map(|value| value.chars().take(180).collect::<String>())
    .collect::<Vec<_>>()
    .join("\n");
    Some(serde_json::json!({
        "timestamp": event.timestamp,
        "errorMessage": message,
        "errorType": format!("{source}.{kind}").chars().take(100).collect::<String>(),
        "stackTrace": stack,
        "platform": "macOS",
        "osName": "macOS",
        "osVersion": os_version,
        "appVersion": glim_core::VERSION,
        "sdkVersion": "glim@4",
        "sessionId": session_id,
        "severity": if source == "app_panicked" { "fatal" } else { "error" },
        "kind": if source == "app_panicked" { "unhandled" } else { "handled" },
        "isDebug": is_debug(),
    }))
}

pub fn updater_phase(
    phase: &'static str,
    stage: &'static str,
    kind: &'static str,
    code: i64,
    domain: &'static str,
    underlying_domain: &'static str,
    underlying_code: i64,
) {
    track("update_phase_changed", [("phase", text(phase))]);
    if phase == "error" {
        track(
            "updater_error",
            [
                ("error_stage", text(stage)),
                ("error_kind", text(kind)),
                ("error_code", integer(code)),
                ("error_domain", text(domain)),
                ("underlying_error_domain", text(underlying_domain)),
                ("underlying_error_code", integer(underlying_code)),
                (
                    "error_signature",
                    signature(&[
                        "updater",
                        stage,
                        kind,
                        &code.to_string(),
                        domain,
                        underlying_domain,
                        &underlying_code.to_string(),
                    ]),
                ),
            ],
        );
    }
}

struct ErrorDelivery {
    pending: VecDeque<serde_json::Value>,
    next_upload: Instant,
    consecutive_failures: u64,
    failures: u64,
    dropped: u64,
}
impl ErrorDelivery {
    fn new() -> Self {
        Self {
            pending: VecDeque::new(),
            next_upload: Instant::now(),
            consecutive_failures: 0,
            failures: 0,
            dropped: 0,
        }
    }

    fn enqueue(&mut self, payload: serde_json::Value) {
        if self.pending.len() == ERROR_QUEUE_CAPACITY {
            self.pending.pop_front();
            self.dropped = self.dropped.saturating_add(1);
        }
        self.pending.push_back(payload);
    }

    fn flush_one(&mut self, config: &Config, cancel: &Cancellation, closing: bool) -> Result<()> {
        if self.pending.is_empty() || (!closing && Instant::now() < self.next_upload) {
            return Ok(());
        }
        cancel.check()?;
        let body = tempfile::NamedTempFile::new()?;
        serde_json::to_writer(body.reopen()?, &self.pending[0])?;
        let response = tempfile::NamedTempFile::new()?;
        let status = crate::work::run(
            curl()
                .args([
                    "--request",
                    "POST",
                    "--header",
                    "Content-Type: application/json",
                    "--header",
                    &format!("App-Key: {}", config.app_key),
                    "--data-binary",
                    &format!("@{}", body.path().display()),
                    "--output",
                    "/dev/null",
                    "--write-out",
                    "%{http_code}",
                    "--url",
                    &format!("{}/api/v0/error", config.host.trim_end_matches('/')),
                ])
                .stdout(Stdio::from(response.reopen()?)),
            cancel,
        );
        cancel.check()?;
        let mut code = String::new();
        response.reopen()?.take(3).read_to_string(&mut code)?;
        let code = code.parse::<u16>().unwrap_or(0);
        if status.is_ok_and(|status| status.success()) && (200..300).contains(&code) {
            self.pending.pop_front();
            self.consecutive_failures = 0;
            self.next_upload = Instant::now();
        } else {
            self.failures = self.failures.saturating_add(1);
            self.consecutive_failures = self.consecutive_failures.saturating_add(1);
            self.next_upload =
                Instant::now() + Duration::from_secs(1 << self.consecutive_failures.min(6));
            // Retry transport failures, timeouts, rate limits and server errors.
            // Rejected payloads/keys cannot recover by retrying the same report.
            if closing || ((400..500).contains(&code) && !matches!(code, 408 | 429)) {
                self.pending.pop_front();
                self.dropped = self.dropped.saturating_add(1);
            }
        }
        Ok(())
    }
}

impl Worker {
    pub fn run(self, cancel: &Cancellation) {
        // Telemetry transport errors must never enter the ordinary error logger
        // and recursively create more telemetry. Counters report later recovery.
        let _ = self.run_inner(cancel);
    }
    fn run_inner(&self, cancel: &Cancellation) -> Result<()> {
        cancel.check()?;
        if !self.session.consent.any() {
            return Ok(());
        }
        let installation = self
            .session
            .consent
            .usage
            .then(installation_id)
            .and_then(Result::ok);
        let config = configuration(cancel)?;
        let os_build = os_version("-buildVersion", cancel);
        let os_version = os_version("-productVersion", cancel);
        let system = serde_json::json!({
            "osName": "macOS", "osVersion": os_version,
            "engineName": "GPUI", "engineVersion": "0.7.1",
            "appVersion": glim_core::VERSION, "isDebug": is_debug(),
            "appBuildNumber": self.session.build_number,
            "sdkVersion": "glim@4", "locale": crate::locale::code(),
        });
        let mut session_id = self.session.id.clone();
        let mut session_started = Instant::now();
        let mut last_flush = Instant::now();
        let mut failures = 0_u64;
        let mut next_upload = Instant::now();
        let mut errors = ErrorDelivery::new();
        loop {
            cancel.check()?;
            if session_started.elapsed() >= Duration::from_secs(24 * 60 * 60) {
                session_id = format!(
                    "{}{:08}",
                    chrono::Utc::now().timestamp(),
                    std::process::id() % 100_000_000
                );
                session_started = Instant::now();
            }
            if !self.session.accepting.load(Ordering::Relaxed)
                && !self.session.closing.load(Ordering::Relaxed)
            {
                return Ok(());
            }
            let closing = self.session.closing.load(Ordering::Relaxed);
            let ready = {
                let queue = self
                    .session
                    .queue
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                (Instant::now() >= next_upload || closing)
                    && (queue.urgent
                        || queue.events.len() >= BATCH_SIZE
                        || last_flush.elapsed() >= FLUSH_INTERVAL
                        || closing)
            };
            if !ready {
                errors.flush_one(&config, cancel, closing)?;
                let _ = self.wake.recv_timeout(Duration::from_millis(100));
                continue;
            }
            let events = {
                let mut queue = self
                    .session
                    .queue
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                queue.urgent = false;
                let closing = self.session.closing.load(Ordering::Relaxed);
                let slots = QUEUE_CAPACITY.saturating_sub(queue.events.len());
                let repeats = queue
                    .errors
                    .values_mut()
                    .filter(|count| {
                        count.suppressed > 0 && (closing || count.at.elapsed() >= ERROR_INTERVAL)
                    })
                    .take(slots)
                    .map(|count| {
                        let mut props = count.props.clone();
                        props.insert("occurrences", count.suppressed.into());
                        props.insert(
                            "event_sequence",
                            self.session.sequence.fetch_add(1, Ordering::Relaxed).into(),
                        );
                        count.suppressed = 0;
                        count.at = Instant::now();
                        Event {
                            timestamp: chrono::Utc::now().to_rfc3339(),
                            name: "error_repeated",
                            props,
                        }
                    })
                    .collect::<Vec<_>>();
                queue.events.extend(repeats);
                let count = queue.events.len().min(BATCH_SIZE);
                queue.events.drain(..count).collect::<Vec<_>>()
            };
            for event in &events {
                if let Some(payload) =
                    error_payload(event, &session_id, &os_version, self.session.build_number)
                {
                    errors.enqueue(payload);
                }
            }
            errors.flush_one(&config, cancel, closing)?;
            let dropped = self.session.dropped.swap(0, Ordering::Relaxed);
            let suppressed = self.session.suppressed.swap(0, Ordering::Relaxed);
            let error_dropped = errors.dropped;
            let error_failures = errors.failures;
            let mut payload = events
                .iter()
                .filter(|_| self.session.consent.usage)
                .map(|event| {
                    let mut props = event.props.clone();
                    props.insert("os_build", os_build.clone().into());
                    if let Some(id) = &installation {
                        props.insert("installation_id", id.clone().into());
                    }
                    serde_json::json!({
                        "timestamp": event.timestamp, "sessionId": session_id,
                        "eventName": event.name, "systemProps": system, "props": props
                    })
                })
                .collect::<Vec<_>>();
            let health_included = self.session.consent.usage
                && (dropped > 0
                    || suppressed > 0
                    || failures > 0
                    || error_dropped > 0
                    || error_failures > 0)
                && payload.len() < BATCH_SIZE;
            if health_included {
                let mut props = serde_json::json!({
                    "events_dropped": dropped, "errors_suppressed": suppressed,
                    "upload_failures": failures, "schema_version": 4,
                    "usage_statistics": true,
                    "error_reports_dropped": error_dropped,
                    "error_upload_failures": error_failures,
                    "telemetry_environment": environment(),
                    "architecture": std::env::consts::ARCH, "os_build": os_build,
                    "event_sequence": self.session.sequence.fetch_add(1, Ordering::Relaxed),
                });
                if let Some(id) = &installation {
                    props["installation_id"] = id.clone().into();
                }
                payload.push(serde_json::json!({"timestamp": chrono::Utc::now().to_rfc3339(), "sessionId": session_id,
                    "eventName": "telemetry_health", "systemProps": system,
                    "props": props}));
            } else {
                self.session.dropped.fetch_add(dropped, Ordering::Relaxed);
                self.session
                    .suppressed
                    .fetch_add(suppressed, Ordering::Relaxed);
            }
            last_flush = Instant::now();
            if !payload.is_empty() {
                let body = tempfile::NamedTempFile::new()?;
                serde_json::to_writer(body.reopen()?, &payload)?;
                let delivered = crate::work::run(
                    curl().args([
                        "--request",
                        "POST",
                        "--header",
                        "Content-Type: application/json",
                        "--header",
                        &format!("App-Key: {}", config.app_key),
                        "--data-binary",
                        &format!("@{}", body.path().display()),
                        "--url",
                        &format!("{}/api/v0/events", config.host.trim_end_matches('/')),
                    ]),
                    cancel,
                )
                .is_ok_and(|status| status.success());
                if delivered {
                    failures = 0;
                    if health_included {
                        errors.dropped = 0;
                        errors.failures = 0;
                    }
                } else {
                    failures = failures.saturating_add(1);
                    next_upload = Instant::now() + Duration::from_secs(1 << failures.min(6));
                    self.session.dropped.fetch_add(
                        events.len() as u64 + if health_included { dropped } else { 0 },
                        Ordering::Relaxed,
                    );
                    if health_included {
                        self.session
                            .suppressed
                            .fetch_add(suppressed, Ordering::Relaxed);
                    }
                }
            }
            if self.session.closing.load(Ordering::Relaxed)
                && errors.pending.is_empty()
                && self
                    .session
                    .queue
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .events
                    .is_empty()
            {
                return Ok(());
            }
        }
    }
}

/// Concrete reader operation, independent of repaint and background refresh.
pub fn reader_feature(
    kind: &'static str,
    action: &'static str,
    extra: impl IntoIterator<Item = (&'static str, Property)>,
) {
    let mut props = vec![("reader_kind", text(kind)), ("action", text(action))];
    props.extend(extra);
    track("reader_feature", props);
}

#[cfg(test)]
#[path = "../build/distribution.rs"]
mod distribution_policy;

#[cfg(test)]
mod tests {
    use super::installation_id_in;
    use std::sync::{Arc, Barrier};

    #[test]
    fn consent_preserves_legacy_compatibility_and_rejects_corrupt_state() -> anyhow::Result<()> {
        use super::Consent;
        use crate::storage::{open_at, set_setting, setting};

        let directory = tempfile::tempdir()?;
        let mut db = open_at(directory.path())?;
        assert_eq!(Consent::load_from(&db)?, None);
        set_setting(&db, "telemetry", "true\n")?;
        assert_eq!(
            Consent::load_from(&db)?,
            Some(Consent {
                usage: true,
                diagnostics: true
            })
        );

        let split = Consent {
            usage: true,
            diagnostics: false,
        };
        split.save_to(&mut db)?;
        assert_eq!(Consent::load_from(&db)?, Some(split));
        assert_eq!(setting(&db, "telemetry")?.as_deref(), Some("false"));

        set_setting(&db, "telemetry-consent", "{invalid")?;
        set_setting(&db, "telemetry", "true")?;
        assert!(Consent::load_from(&db).is_err());
        Ok(())
    }

    #[test]
    fn shortcut_contract_distinguishes_new_commands_and_scrubs_input() {
        let props = |key, command, shift| {
            super::shortcut_properties(key, command, false, false, shift)
                .into_iter()
                .map(|(key, value)| (key, value.0))
                .collect::<std::collections::BTreeMap<_, _>>()
        };
        assert_eq!(props("g", true, false)["shortcut"], "Cmd+G");
        assert_eq!(props("m", true, true)["shortcut"], "Cmd+Shift+M");
        assert_eq!(props("M", true, true)["shortcut"], "Cmd+Shift+M");
        assert_eq!(
            props("用户输入及路径/secret.txt", true, false)["key_token"],
            "other_bound_key"
        );
        assert_eq!(props("g", false, false)["key_token"], "other_bound_key");
        assert_eq!(props("space", false, true)["shortcut"], "Shift+SPACE");
        let key = super::native_shortcut_key(8);
        assert_eq!(props(key, true, true)["shortcut"], "Cmd+Shift+C");
        assert_eq!(super::native_shortcut_key(u64::MAX), "other_bound_key");
        assert_eq!(super::native_shortcut_token(u64::from(b'i')), Some("i"));
        assert_eq!(super::native_shortcut_token(u64::MAX), None);
    }

    #[test]
    fn installation_identity_survives_schema_upgrade_and_restarts() -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        let db = crate::storage::open_at(directory.path())?;
        let existing = "0123456789abcdef0123456789abcdef";
        crate::storage::set_setting(&db, "telemetry-installation-id", existing)?;
        assert_eq!(installation_id_in(&db)?, existing);
        db.execute_batch("ALTER TABLE sessions DROP COLUMN window_active; ALTER TABLE sessions DROP COLUMN show_home; PRAGMA user_version=2;")?;
        drop(db);
        for _ in 0..3 {
            let db = crate::storage::open_at(directory.path())?;
            assert_eq!(installation_id_in(&db)?, existing);
            assert_eq!(
                db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
                3
            );
        }
        Ok(())
    }
    #[test]
    fn concurrent_first_launches_share_one_identity_and_readonly_stores_never_rotate_it()
    -> anyhow::Result<()> {
        let directory = tempfile::tempdir()?;
        drop(crate::storage::open_at(directory.path())?);
        let barrier = Arc::new(Barrier::new(6));
        let results = std::thread::scope(|scope| {
            let jobs = (0..6)
                .map(|_| {
                    let barrier = barrier.clone();
                    let path = directory.path();
                    scope.spawn(move || -> anyhow::Result<String> {
                        let db = crate::storage::open_at(path)?;
                        barrier.wait();
                        installation_id_in(&db)
                    })
                })
                .collect::<Vec<_>>();
            jobs.into_iter()
                .map(|job| job.join().unwrap())
                .collect::<anyhow::Result<Vec<_>>>()
        })?;
        assert!(results.iter().all(|value| value == &results[0]));
        assert_eq!(results[0].len(), 32);
        let db = rusqlite::Connection::open_with_flags(
            directory.path().join("glim.sqlite3"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        assert_eq!(installation_id_in(&db)?, results[0]);
        drop(db);
        let memory = rusqlite::Connection::open_in_memory()?;
        memory.execute_batch("CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL); PRAGMA query_only=ON;")?;
        assert!(installation_id_in(&memory).is_err());
        memory.execute_batch("PRAGMA query_only=OFF;")?;
        crate::storage::set_setting(&memory, "telemetry-installation-id", "invalid-existing-id")?;
        assert!(installation_id_in(&memory).is_err());
        assert_eq!(
            crate::storage::setting(&memory, "telemetry-installation-id")?.as_deref(),
            Some("invalid-existing-id")
        );
        Ok(())
    }
}
