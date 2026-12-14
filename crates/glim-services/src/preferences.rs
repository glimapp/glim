//! Application preferences and workspace state backed by the shared SQLite store.
use crate::storage::{self, set_setting, setting};
use anyhow::Result;
use glim_core::{ExplorerExpansion, RecentWorkspace};
use std::{collections::BTreeMap, path::PathBuf};

pub fn workspace_restore() -> Result<(Vec<PathBuf>, Option<RecentWorkspace>)> {
    workspace_restore_in(&mut storage::open()?)
}

fn workspace_restore_in(
    db: &mut rusqlite::Connection,
) -> Result<(Vec<PathBuf>, Option<RecentWorkspace>)> {
    let tx = db.transaction()?;
    let roots = storage::paths(&tx, "workspace", "")?;
    let recent = storage::sessions::recent_at(&tx)?
        .into_iter()
        .find(|workspace| workspace.folders == roots);
    tx.commit()?;
    Ok((roots, recent))
}
pub fn explorer_expansion(roots: &[PathBuf]) -> Result<ExplorerExpansion> {
    let db = storage::open()?;
    roots
        .iter()
        .map(|root| {
            Ok((
                root.clone(),
                storage::paths(&db, "explorer", storage::path_text(root)?)?,
            ))
        })
        .collect()
}
pub fn save_explorer_expansion(roots: &[PathBuf], expanded: &ExplorerExpansion) -> Result<()> {
    let mut db = storage::open()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for root in roots {
        let paths = expanded
            .get(root)
            .into_iter()
            .flatten()
            .filter(|p| p.starts_with(root))
            .cloned()
            .collect::<Vec<_>>();
        storage::save_paths(&tx, "explorer", storage::path_text(root)?, &paths)?;
    }
    tx.commit()?;
    Ok(())
}
pub fn recent_workspaces() -> Result<Vec<RecentWorkspace>> {
    let mut db = storage::open()?;
    let tx = db.transaction()?;
    let recent = storage::sessions::recent_at(&tx)?;
    tx.commit()?;
    Ok(recent)
}
pub fn remember_recent_workspace(workspace: RecentWorkspace) -> Result<Vec<RecentWorkspace>> {
    remember_recent_in(&mut storage::open()?, workspace)
}

fn remember_recent_in(
    db: &mut rusqlite::Connection,
    mut workspace: RecentWorkspace,
) -> Result<Vec<RecentWorkspace>> {
    let remote = crate::remote::is_remote_id(&workspace.id);
    let local_folders = (!remote).then(|| workspace.folders.clone());
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut recent = storage::sessions::recent_at(&tx)?;
    if workspace.name.is_none() {
        workspace.name = recent
            .iter()
            .find(|e| {
                e.id == workspace.id
                    || (!remote
                        && !crate::remote::is_remote_id(&e.id)
                        && e.folders == workspace.folders)
            })
            .and_then(|e| e.name.clone());
    }
    recent.retain(|e| {
        e.id != workspace.id
            && (remote
                || crate::remote::is_remote_id(&e.id)
                || workspace.folders.is_empty()
                || e.folders != workspace.folders)
    });
    if !workspace.folders.is_empty() {
        recent.insert(0, workspace);
    }
    storage::sessions::save_recent_at(&tx, &recent)?;
    if let Some(folders) = local_folders {
        storage::save_paths(&tx, "workspace", "", &folders)?;
    }
    tx.commit()?;
    Ok(recent)
}
pub fn remove_recent_workspace(id: &str) -> Result<Vec<RecentWorkspace>> {
    let mut db = storage::open()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut recent = storage::sessions::recent_at(&tx)?;
    recent.retain(|e| e.id != id);
    storage::sessions::save_recent_at(&tx, &recent)?;
    tx.commit()?;
    Ok(recent)
}
fn get(key: &str) -> Result<Option<String>> {
    setting(&storage::open()?, key)
}
fn set(key: &str, value: &str) -> Result<()> {
    set_setting(&storage::open()?, key, value)
}
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct GitPreferences {
    pub worktrees: bool,
}
impl Default for GitPreferences {
    fn default() -> Self {
        Self { worktrees: true }
    }
}
pub fn git_preferences() -> GitPreferences {
    get("git-preferences")
        .ok()
        .flatten()
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or_default()
}
pub fn save_git_preferences(value: GitPreferences) -> Result<()> {
    set("git-preferences", &serde_json::to_string(&value)?)
}

pub fn word_wrap() -> bool {
    get("word-wrap")
        .ok()
        .flatten()
        .is_some_and(|v| v.trim() == "true")
}
pub fn save_word_wrap(enabled: bool) -> Result<()> {
    set("word-wrap", &enabled.to_string())
}

pub fn font_sizes() -> std::collections::BTreeMap<String, u8> {
    get("font-sizes")
        .ok()
        .flatten()
        .and_then(|v| serde_json::from_str(&v).ok())
        .unwrap_or_default()
}
pub fn save_font_sizes(sizes: &std::collections::BTreeMap<String, u8>) -> Result<()> {
    set("font-sizes", &serde_json::to_string(sizes)?)
}

pub fn reader_font() -> Option<String> {
    get("reader-font").ok().flatten()
}

pub fn save_reader_font(id: &str) -> Result<()> {
    set("reader-font", id)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}
pub fn appearance() -> Appearance {
    match get("appearance").ok().flatten().as_deref().map(str::trim) {
        Some("light") => Appearance::Light,
        Some("dark") => Appearance::Dark,
        _ => Appearance::System,
    }
}
pub fn save_appearance(value: Appearance) -> Result<()> {
    set(
        "appearance",
        match value {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        },
    )
}
#[derive(Clone, Copy)]
pub enum PreviewPreference {
    Html,
    Markdown,
    Csv,
}

impl PreviewPreference {
    fn key(self) -> &'static str {
        match self {
            Self::Html => "html-view",
            Self::Markdown => "markdown-view",
            Self::Csv => "csv-view",
        }
    }

    pub fn default_preview(self) -> bool {
        !matches!(self, Self::Csv)
    }

    fn load_from(self, db: &rusqlite::Connection) -> bool {
        storage::setting(db, self.key())
            .ok()
            .flatten()
            .map_or_else(|| self.default_preview(), |value| value.trim() != "source")
    }

    pub fn save(self, preview: bool) -> Result<()> {
        set(self.key(), if preview { "preview" } else { "source" })
    }
}

pub struct ReadingModes([bool; 3]);

impl ReadingModes {
    pub fn load() -> Self {
        let db = storage::open().ok();
        Self(
            [
                PreviewPreference::Html,
                PreviewPreference::Markdown,
                PreviewPreference::Csv,
            ]
            .map(|kind| {
                db.as_ref()
                    .map_or_else(|| kind.default_preview(), |db| kind.load_from(db))
            }),
        )
    }

    pub fn preview(&self, kind: PreviewPreference) -> bool {
        self.0[kind as usize]
    }

    pub fn set_preview(&mut self, kind: PreviewPreference, preview: bool) {
        self.0[kind as usize] = preview;
    }
}

pub fn language() -> Option<String> {
    get("language")
        .ok()
        .flatten()
        .filter(|v| crate::locale::supported(v.trim()))
        .map(|v| v.trim().to_owned())
}
pub fn save_language(language: &str) -> Result<()> {
    anyhow::ensure!(crate::locale::supported(language), "Unknown language");
    set("language", language)
}
pub fn workspace_sessions() -> Result<BTreeMap<String, glim_core::session::WorkspaceSession>> {
    Ok(storage::sessions::load(&storage::open()?, "workspace")?
        .into_iter()
        .filter_map(|(id, sessions)| sessions.into_iter().next().map(|s| (id, s)))
        .collect())
}
pub fn save_workspace_sessions(
    sessions: &BTreeMap<String, glim_core::session::WorkspaceSession>,
) -> Result<()> {
    save_groups(
        "workspace",
        &sessions
            .iter()
            .map(|(id, s)| (id.clone(), vec![s.clone()]))
            .collect(),
    )
}
pub fn window_sessions() -> Result<BTreeMap<String, Vec<glim_core::session::WorkspaceSession>>> {
    storage::sessions::load(&storage::open()?, "window")
}
pub fn save_window_sessions(
    windows: &BTreeMap<String, Vec<glim_core::session::WorkspaceSession>>,
) -> Result<()> {
    save_groups("window", windows)
}
fn save_groups(
    scope: &str,
    groups: &BTreeMap<String, Vec<glim_core::session::WorkspaceSession>>,
) -> Result<()> {
    let mut db = storage::open()?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    storage::sessions::save(&tx, scope, groups)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_preferences_preserve_existing_keys_and_format_defaults() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let db = storage::open_at(directory.path())?;
        assert!(PreviewPreference::Html.load_from(&db));
        assert!(PreviewPreference::Markdown.load_from(&db));
        assert!(!PreviewPreference::Csv.load_from(&db));

        set_setting(&db, "html-view", " source ")?;
        set_setting(&db, "csv-view", "preview")?;
        assert!(!PreviewPreference::Html.load_from(&db));
        assert!(PreviewPreference::Markdown.load_from(&db));
        assert!(PreviewPreference::Csv.load_from(&db));
        Ok(())
    }

    #[test]
    fn local_roots_and_recent_workspaces_commit_together() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let mut db = storage::open_at(directory.path())?;
        let workspace = |id: &str, root: &str| RecentWorkspace {
            id: id.into(),
            folders: vec![root.into()],
            name: None,
        };
        remember_recent_in(&mut db, workspace("first", "/first"))?;
        remember_recent_in(&mut db, workspace("ssh-workspace-test", "/remote"))?;
        assert_eq!(
            storage::paths(&db, "workspace", "")?,
            [PathBuf::from("/first")]
        );

        db.execute_batch(
            "CREATE TEMP TRIGGER reject_roots BEFORE INSERT ON paths
               WHEN NEW.scope = 'workspace'
               BEGIN SELECT RAISE(ABORT, 'test: root update rejected'); END;",
        )?;
        assert!(remember_recent_in(&mut db, workspace("second", "/second")).is_err());
        assert_eq!(
            storage::paths(&db, "workspace", "")?,
            [PathBuf::from("/first")]
        );
        let ids = storage::sessions::recent_at(&db)?
            .into_iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>();
        assert_eq!(ids, ["ssh-workspace-test", "first"]);
        let (roots, recent) = workspace_restore_in(&mut db)?;
        assert_eq!(roots, [PathBuf::from("/first")]);
        assert_eq!(recent.unwrap().id, "first");
        Ok(())
    }
}
