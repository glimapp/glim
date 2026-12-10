//! Update preparation and one-time session recovery. Run on the background executor.
use anyhow::{Context, Result, ensure};
use glim_core::update::UpdateSession;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, TryLockError},
    io::{self, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};

fn digest(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

fn run(command: &mut std::process::Command) -> Result<()> {
    let output = command.output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

/// Preserve the signed complete bundle, never user documents or preferences.
/// Returns an immutable, verified archive; installation remains Sparkle's job.
pub fn prepare_backup(bundle: &Path) -> Result<PathBuf> {
    prepare_backup_at(bundle, &crate::storage::directory()?.join("UpdateBackups"))
}

fn backup_lock(backups: &Path) -> io::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(backups.join(".lock"))
}

/// Retry interrupted cleanup on launch without waiting for another process.
pub fn clean_up_backups() -> Result<()> {
    clean_up_backups_at(&crate::storage::directory()?.join("UpdateBackups"))
}

fn clean_up_backups_at(backups: &Path) -> Result<()> {
    let lock = match backup_lock(backups) {
        Ok(lock) => lock,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(()),
        Err(TryLockError::Error(error)) => return Err(error.into()),
    }
    clean_abandoned_backups(backups)?;
    let mut archives = Vec::new();
    for entry in fs::read_dir(backups)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && is_backup(&entry.path(), "zip") {
            archives.push((entry.metadata()?.modified()?, entry.path()));
        }
    }
    if archives.len() > 1 {
        archives.sort_unstable_by(|left, right| right.cmp(left));
        if let Some((_, keep)) = archives
            .iter()
            .find(|(_, path)| verify_backup(path).is_ok())
        {
            prune_backups(backups, keep)?;
        }
    }
    Ok(())
}

fn is_backup(path: &Path, extension: &str) -> bool {
    path.extension().and_then(|value| value.to_str()) == Some(extension)
        && path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|stem| stem.strip_prefix("Glim-"))
            .is_some_and(|id| id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

// The lock excludes live backup writers, including older versions.
fn clean_abandoned_backups(backups: &Path) -> Result<()> {
    for entry in fs::read_dir(backups)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir()
            && entry
                .file_name()
                .to_str()
                .and_then(|name| name.strip_prefix(".glim-backup-"))
                .is_some_and(|suffix| {
                    suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
                })
        {
            fs::remove_dir_all(path)?;
        } else if kind.is_file()
            && is_backup(&path, "sha256")
            && !path.with_extension("zip").try_exists()?
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn prepare_backup_at(bundle: &Path, backups: &Path) -> Result<PathBuf> {
    let bundle = bundle.canonicalize()?;
    ensure!(
        bundle.extension().is_some_and(|v| v == "app"),
        "Run an installed Glim.app before updating"
    );
    ensure!(
        !bundle.starts_with("/Volumes")
            && !bundle
                .components()
                .any(|p| p.as_os_str() == "AppTranslocation"),
        "Install Glim in Applications before updating"
    );
    let info = bundle.join("Contents/Info.plist");
    let identity = std::process::Command::new("/usr/libexec/PlistBuddy")
        .args(["-c", "Print :CFBundleIdentifier"])
        .arg(&info)
        .output()?;
    ensure!(
        identity.status.success()
            && matches!(
                String::from_utf8_lossy(&identity.stdout).trim(),
                "io.github.glimapp.glim" | "io.github.jony4.glimpse"
            ),
        "Unexpected application identity"
    );
    run(std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&bundle))?;
    let fingerprint = format!(
        "{}:{}:{}",
        digest(&bundle.join("Contents/MacOS/glim"))?,
        digest(&info)?,
        digest(&bundle.join("Contents/_CodeSignature/CodeResources"))?
    );
    let identifier = format!("{:x}", Sha256::digest(fingerprint.as_bytes()));
    fs::create_dir_all(backups)?;
    let lock = backup_lock(backups)?;
    lock.lock()?;
    clean_abandoned_backups(backups)?;
    let archive = backups.join(format!("Glim-{identifier}.zip"));
    let receipt = archive.with_extension("sha256");
    if archive.is_file()
        && fs::read_to_string(&receipt)
            .ok()
            .is_some_and(|expected| digest(&archive).is_ok_and(|actual| actual == expected))
    {
        prune_backups(backups, &archive)?;
        return Ok(archive);
    }
    let temp = tempfile::Builder::new()
        .prefix(".glim-backup-")
        .tempdir_in(backups)?;
    let copy = temp.path().join("Glim.app");
    run(std::process::Command::new("/usr/bin/ditto")
        .arg(&bundle)
        .arg(&copy))?;
    run(std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&copy))?;
    let prepared = temp.path().join("Glim.zip");
    run(std::process::Command::new("/usr/bin/ditto")
        .args(["-c", "-k", "--sequesterRsrc", "--keepParent"])
        .arg(&copy)
        .arg(&prepared))?;
    fs::File::open(&prepared)?.sync_all()?;
    let hash = digest(&prepared)?;
    let prepared_receipt = temp.path().join("Glim.sha256");
    let mut receipt_file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&prepared_receipt)?;
    receipt_file.write_all(hash.as_bytes())?;
    receipt_file.sync_all()?;
    fs::rename(&prepared, &archive)?;
    fs::rename(&prepared_receipt, &receipt)?;
    verify_backup(&archive)?;
    fs::File::open(backups)?.sync_all()?;
    prune_backups(backups, &archive)?;
    Ok(archive)
}

fn prune_backups(directory: &Path, keep: &Path) -> Result<()> {
    // Only remove archives produced by this app, after the replacement is verified.
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() || entry.path() == keep || !is_backup(&entry.path(), "zip")
        {
            continue;
        }
        fs::remove_file(entry.path())?;
        match fs::remove_file(entry.path().with_extension("sha256")) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub fn verify_backup(archive: &Path) -> Result<()> {
    let expected = fs::read_to_string(archive.with_extension("sha256"))
        .context("The recovery backup receipt is missing")?;
    ensure!(
        digest(archive)? == expected,
        "The recovery backup has changed; prepare a new backup before updating"
    );
    Ok(())
}

#[cfg(test)]
fn write_session_at(directory: &Path, session: &UpdateSession) -> Result<()> {
    validate_session(session)?;
    crate::storage::set_record(
        &crate::storage::open_at(directory)?,
        "update",
        "pending",
        &serde_json::to_string(session)?,
    )
}
fn validate_session(session: &UpdateSession) -> Result<()> {
    ensure!(session.schema == 1, "Unsupported update session format");
    for workspace in &session.workspaces {
        ensure!(
            workspace.active.is_none_or(|i| i < workspace.tabs.len()),
            "Invalid active tab"
        );
    }
    Ok(())
}
pub fn save_session(session: &UpdateSession) -> Result<()> {
    validate_session(session)?;
    crate::storage::set_record(
        &crate::storage::open()?,
        "update",
        "pending",
        &serde_json::to_string(session)?,
    )
}
pub fn clear_session() -> Result<()> {
    crate::storage::open()?.execute(
        "DELETE FROM records WHERE kind='update' AND id='pending'",
        [],
    )?;
    Ok(())
}
/// Consume or quarantine atomically: a bad session cannot loop on every launch.
/// Restore even after an installer failure left the old build in place. Explicit
/// cancellation clears the checkpoint; loading always consumes it at most once.
pub fn take_session(current_build: &str) -> Result<Option<UpdateSession>> {
    take_session_from(crate::storage::open()?, current_build)
}
fn take_session_from(
    mut db: rusqlite::Connection,
    current_build: &str,
) -> Result<Option<UpdateSession>> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let Some(payload) = crate::storage::record(&tx, "update", "pending")? else {
        return Ok(None);
    };
    let parsed = read_session(payload.as_bytes()).and_then(|session| {
        validate_session(&session)?;
        Ok(session)
    });
    if parsed.is_ok() {
        ensure!(
            !current_build.is_empty(),
            "Cannot identify the running build"
        );
    }
    crate::storage::set_record(
        &tx,
        "update",
        if parsed.is_ok() { "last" } else { "rejected" },
        &payload,
    )?;
    tx.execute(
        "DELETE FROM records WHERE kind='update' AND id='pending'",
        [],
    )?;
    tx.commit()?;
    parsed.map(Some)
}
// Older releases could checkpoint Git-only tabs. Retiring those readers must
// not reject the whole window and lose the ordinary file tabs during upgrade.
fn read_session(reader: impl Read) -> Result<UpdateSession> {
    let mut value: serde_json::Value = serde_json::from_reader(reader)?;
    if value.get("schema").and_then(|v| v.as_u64()) == Some(1)
        && let Some(workspaces) = value.get_mut("workspaces").and_then(|v| v.as_array_mut())
    {
        for workspace in workspaces {
            let old_active = workspace.get("active").and_then(|v| v.as_u64());
            let Some(tabs) = workspace.get_mut("tabs").and_then(|v| v.as_array_mut()) else {
                continue;
            };
            if let Some(active) = old_active {
                ensure!(active < tabs.len() as u64, "Invalid active tab");
            }
            let retained = tabs
                .iter()
                .enumerate()
                .filter_map(|(index, tab)| {
                    (!matches!(
                        tab.get("kind").and_then(|v| v.as_str()),
                        Some("diff" | "commit")
                    ))
                    .then_some(index)
                })
                .collect::<Vec<_>>();
            let active = old_active.and_then(|active| {
                retained
                    .iter()
                    .position(|index| *index as u64 >= active)
                    .or_else(|| retained.len().checked_sub(1))
            });
            let mut index = 0;
            tabs.retain(|_| {
                let keep = retained.binary_search(&index).is_ok();
                index += 1;
                keep
            });
            if old_active.is_some() {
                workspace["active"] = serde_json::to_value(active)?;
            }
        }
    }
    Ok(serde_json::from_value(value)?)
}
#[cfg(test)]
fn take_session_at(directory: &Path, current_build: &str) -> Result<Option<UpdateSession>> {
    take_session_from(crate::storage::open_at(directory)?, current_build)
}

#[cfg(test)]
mod tests {
    use super::*;
    use glim_core::session::{SessionTab, WorkspaceSession};
    #[test]
    fn upgrading_legacy_tabs_preserves_files_and_remaps_active() -> Result<()> {
        let input = serde_json::json!({"schema":1,"source_build":"30","target_build":"31","workspaces":[
            {"roots":["/project"],"tabs":[
                {"kind":"diff","root":"/project"},
                {"kind":"file","path":"/project/note.md","preview":true},
                {"kind":"commit","root":"/project"},
                {"kind":"playlist","path":"/project/music","shuffle":false}
            ],"active":3}
        ]});
        let session = read_session(input.to_string().as_bytes())?;
        validate_session(&session)?;
        assert_eq!(session.workspaces[0].tabs.len(), 2);
        assert_eq!(session.workspaces[0].active, Some(1));
        assert!(
            matches!(&session.workspaces[0].tabs[0], SessionTab::File { path, .. } if path == Path::new("/project/note.md"))
        );
        let mut retired_active = input.clone();
        retired_active["workspaces"][0]["active"] = 2.into();
        assert_eq!(
            read_session(retired_active.to_string().as_bytes())?.workspaces[0].active,
            Some(1)
        );
        let mut invalid = input;
        invalid["workspaces"][0]["tabs"][0]["kind"] = "unknown".into();
        assert!(read_session(invalid.to_string().as_bytes()).is_err());
        Ok(())
    }
    #[test]
    fn checkpoint_recovers_failed_installs_and_is_consumed_once_after_upgrade() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let session = UpdateSession {
            schema: 1,
            source_build: "12".into(),
            target_build: "13".into(),
            workspaces: vec![WorkspaceSession {
                roots: vec!["/tmp/project".into()],
                tabs: vec![SessionTab::File {
                    path: "/tmp/project/notes.md".into(),
                    preview: false,
                }],
                active: Some(0),
                ..Default::default()
            }],
        };
        write_session_at(directory.path(), &session)?;
        assert_eq!(
            take_session_at(directory.path(), "12")?,
            Some(session.clone())
        );
        write_session_at(directory.path(), &session)?;
        assert_eq!(take_session_at(directory.path(), "13")?, Some(session));
        assert!(take_session_at(directory.path(), "13")?.is_none());
        Ok(())
    }
    #[test]
    fn invalid_active_tab_never_replaces_a_saved_checkpoint() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let session = UpdateSession {
            schema: 1,
            source_build: "12".into(),
            target_build: "13".into(),
            workspaces: vec![WorkspaceSession {
                active: Some(3),
                ..Default::default()
            }],
        };
        assert!(write_session_at(directory.path(), &session).is_err());
        assert!(
            crate::storage::record(
                &crate::storage::open_at(directory.path())?,
                "update",
                "pending"
            )?
            .is_none()
        );
        Ok(())
    }
    #[test]
    fn corrupted_checkpoint_is_quarantined_instead_of_repeating_on_launch() -> Result<()> {
        let dir = tempfile::tempdir()?;
        fs::write(dir.path().join("update-session.json"), "not json")?;
        assert!(take_session_at(dir.path(), "13").is_err());
        assert!(take_session_at(dir.path(), "13")?.is_none());
        assert!(
            crate::storage::record(&crate::storage::open_at(dir.path())?, "update", "rejected")?
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn retention_removes_only_previous_app_archives_and_receipts() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let keep = directory
            .path()
            .join(format!("Glim-{}.zip", "a".repeat(64)));
        let old = directory
            .path()
            .join(format!("Glim-{}.zip", "b".repeat(64)));
        for archive in [&keep, &old] {
            fs::write(archive, b"bundle")?;
            fs::write(archive.with_extension("sha256"), digest(archive)?)?;
        }
        let unrelated = directory.path().join("personal.zip");
        fs::write(&unrelated, b"keep")?;
        verify_backup(&keep)?;
        prune_backups(directory.path(), &keep)?;
        assert!(keep.is_file());
        assert!(keep.with_extension("sha256").is_file());
        assert!(!old.exists());
        assert!(!old.with_extension("sha256").exists());
        assert!(unrelated.is_file());
        Ok(())
    }

    #[test]
    fn launch_recovers_interrupted_backup_cleanup_without_touching_a_live_writer() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let backups = dir.path();
        let verified = backups.join(format!("Glim-{}.zip", "a".repeat(64)));
        fs::write(&verified, b"verified archive")?;
        fs::write(verified.with_extension("sha256"), digest(&verified)?)?;
        let incomplete = backups.join(format!("Glim-{}.zip", "b".repeat(64)));
        fs::write(&incomplete, b"unverified archive")?;
        let orphan = backups.join(format!("Glim-{}.sha256", "c".repeat(64)));
        fs::write(&orphan, "orphaned receipt")?;
        let staging = backups.join(".glim-backup-aB123z");
        fs::create_dir(&staging)?;
        fs::write(staging.join("Glim.zip"), "interrupted archive")?;
        let unrelated = backups.join(".glim-backup-personal");
        fs::create_dir(&unrelated)?;

        let lock = backup_lock(backups)?;
        lock.lock()?;
        clean_up_backups_at(backups)?;
        assert!(staging.exists() && orphan.exists() && incomplete.exists());
        drop(lock);

        clean_up_backups_at(backups)?;
        clean_up_backups_at(backups)?;
        verify_backup(&verified)?;
        assert!(!staging.exists() && !orphan.exists() && !incomplete.exists());
        assert!(unrelated.is_dir());
        Ok(())
    }

    #[test]
    fn signed_backup_survives_source_replacement_and_detects_tampering() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let bundle = dir.path().join("Glim.app");
        let contents = bundle.join("Contents");
        fs::create_dir_all(contents.join("MacOS"))?;
        let source = dir.path().join("main.c");
        fs::write(&source, "int main(void) { return 0; }")?;
        let binary = contents.join("MacOS/glim");
        run(std::process::Command::new("cc")
            .arg(&source)
            .arg("-o")
            .arg(&binary))?;
        fs::write(
            contents.join("Info.plist"),
            r#"<?xml version="1.0"?><plist version="1.0"><dict><key>CFBundleIdentifier</key><string>io.github.jony4.glimpse</string><key>CFBundleExecutable</key><string>glim</string><key>CFBundlePackageType</key><string>APPL</string><key>CFBundleVersion</key><string>1</string></dict></plist>"#,
        )?;
        run(std::process::Command::new("codesign")
            .args(["--force", "--sign", "-", "--timestamp=none"])
            .arg(&bundle))?;
        let backups = dir.path().join("backups");
        let archive = prepare_backup_at(&bundle, &backups)?;
        assert_eq!(prepare_backup_at(&bundle, &backups)?, archive);
        verify_backup(&archive)?;
        fs::write(&binary, "damaged application")?;
        assert!(prepare_backup_at(&bundle, &backups).is_err());
        let restored = dir.path().join("restored");
        run(std::process::Command::new("ditto")
            .args(["-x", "-k"])
            .arg(&archive)
            .arg(&restored))?;
        run(std::process::Command::new("codesign")
            .args(["--verify", "--deep", "--strict"])
            .arg(restored.join("Glim.app")))?;
        fs::OpenOptions::new()
            .append(true)
            .open(&archive)?
            .write_all(b"tampered")?;
        assert!(verify_backup(&archive).is_err());
        Ok(())
    }
}
