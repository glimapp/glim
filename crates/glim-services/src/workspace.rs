use crate::limits as reader_limits;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use glim_core::DirectoryEntry;
use ignore::WalkBuilder;

mod moving;
pub use moving::{move_entry, rename_entry};

pub struct FolderSnapshot {
    pub root: PathBuf,
    pub entries: Vec<DirectoryEntry>,
}

pub fn discover_git_roots(
    roots: &[PathBuf],
    cancel: &crate::work::Cancellation,
) -> Result<Vec<PathBuf>> {
    crate::git::ensure_enabled()?;
    let mut repositories = Vec::new();
    for root in roots {
        for directory in root.ancestors() {
            cancel.check()?;
            // Worktrees and submodules use a .git file instead of a directory.
            if directory.join(".git").exists() {
                if !repositories.iter().any(|root| root == directory) {
                    repositories.push(directory.to_path_buf());
                }
                break;
            }
        }
    }
    Ok(repositories)
}

pub fn create_folder(path: &Path) -> Result<()> {
    std::fs::create_dir(path).with_context(|| format!("Cannot create folder {}", path.display()))
}

pub fn create_file(path: &Path) -> Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("Cannot create file {}", path.display()))?;
    Ok(())
}

pub fn open_folder(path: &Path) -> Result<FolderSnapshot> {
    open_folder_cancellable(path, &crate::work::Cancellation::default())
}

pub fn open_folder_cancellable(
    path: &Path,
    cancel: &crate::work::Cancellation,
) -> Result<FolderSnapshot> {
    cancel.check()?;
    let root = path
        .canonicalize()
        .with_context(|| format!("Cannot open {}", path.display()))?;
    let entries = list_directory_cancellable(&root, cancel)?;
    Ok(FolderSnapshot { root, entries })
}

/// Read only immediate children, including directory links for on-demand expansion.
/// Recursive walks still do not follow links.
pub fn list_directory(path: &Path) -> Result<Vec<DirectoryEntry>> {
    list_directory_cancellable(path, &crate::work::Cancellation::default())
}

pub fn list_directory_cancellable(
    path: &Path,
    cancel: &crate::work::Cancellation,
) -> Result<Vec<DirectoryEntry>> {
    cancel.check()?;
    let metadata = std::fs::metadata(path)?;
    if !metadata.is_dir() {
        return Err(std::io::Error::from(std::io::ErrorKind::NotADirectory).into());
    }
    let mut entries = Vec::new();
    for entry in workspace_walk(path).max_depth(Some(1)).build() {
        cancel.check()?;
        let entry = entry.with_context(|| format!("Cannot read {}", path.display()))?;
        if entry.depth() == 0 {
            continue;
        }
        let Some(kind) = entry.file_type() else {
            continue;
        };
        // Resolve only the entry type; retain the link path so expansion stays
        // inside the current workspace instead of opening its target as a workspace.
        let is_dir = kind.is_dir() || (kind.is_symlink() && entry.path().is_dir());
        let is_document_package = is_dir && crate::preview::is_iwork(entry.path());
        entries.push(DirectoryEntry {
            path: entry.into_path(),
            is_dir: is_dir && !is_document_package,
            is_symlink: kind.is_symlink(),
        });
    }
    cancel.check()?;
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.path.file_name().cmp(&b.path.file_name()))
    });
    Ok(entries)
}

/// Keep workspace visibility consistent across directory browsing and searches.
pub(crate) fn workspace_walk(path: &Path) -> WalkBuilder {
    let mut walk = WalkBuilder::new(path);
    walk.standard_filters(false)
        .follow_links(false)
        .filter_entry(|entry| entry.file_name() != ".git");
    walk
}

pub struct SearchPage {
    pub paths: Vec<PathBuf>,
    pub more: bool,
}
/// Order search roots and omit duplicates and paths already covered by a parent.
/// Use path components only, so local and remote callers share the same scope.
pub(crate) fn search_roots(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = roots.to_vec();
    roots.sort();
    roots.dedup();
    roots
        .iter()
        .filter(|path| {
            !roots
                .iter()
                .any(|other| other != *path && path.starts_with(other))
        })
        .cloned()
        .collect()
}

pub fn search_files(root: &Path, query: &str) -> Vec<PathBuf> {
    search_page(
        &[root.to_path_buf()],
        query,
        0,
        &crate::work::Cancellation::default(),
    )
    .map(|page| page.paths)
    .unwrap_or_default()
}
pub fn search_page(
    roots: &[PathBuf],
    query: &str,
    offset: usize,
    cancel: &crate::work::Cancellation,
) -> Result<SearchPage> {
    let query = query.trim().to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    let mut paths = Vec::new();
    if terms.is_empty() {
        return Ok(SearchPage { paths, more: false });
    }
    let roots = search_roots(roots);
    let mut skipped = 0;
    for root in roots {
        for entry in workspace_walk(&root)
            .sort_by_file_name(|a, b| a.cmp(b))
            .build()
        {
            cancel.check()?;
            let Ok(entry) = entry else {
                continue;
            };
            if !entry.file_type().is_some_and(|t| t.is_file()) {
                continue;
            }
            let path = entry.into_path();
            let relative = path
                .strip_prefix(&root)
                .unwrap_or(&path)
                .to_string_lossy()
                .to_lowercase();
            if !terms.iter().all(|term| relative.contains(term)) {
                continue;
            }
            if skipped < offset {
                skipped += 1;
                continue;
            }
            if paths.len() == reader_limits::WORKSPACE_SEARCH_RESULTS {
                return Ok(SearchPage { paths, more: true });
            }
            paths.push(path);
        }
    }
    Ok(SearchPage { paths, more: false })
}

/// Move the entry itself to macOS Trash. Never resolve a symlink to its target.
pub fn trash_entry(path: &Path) -> Result<()> {
    let _guard = crate::files::SAVE_LOCK
        .lock()
        .map_err(|_| anyhow::anyhow!("File operation lock unavailable"))?;
    let path = std::path::absolute(path)?;
    ensure!(
        path.parent().is_some() && path.file_name().is_some(),
        "Cannot trash a filesystem root"
    );
    std::fs::symlink_metadata(&path).context("The item no longer exists")?;
    run_file_operation(&[std::ffi::OsStr::new("--trash"), path.as_os_str()])
}

fn run_file_operation(arguments: &[&std::ffi::OsStr]) -> Result<()> {
    use std::{os::unix::fs::PermissionsExt, process::Command};
    let directory = tempfile::tempdir()?;
    let helper = directory.path().join("glim-file-operation");
    std::fs::write(
        &helper,
        include_bytes!(concat!(env!("OUT_DIR"), "/glim-preview")),
    )?;
    std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o700))?;
    let output = Command::new(helper).args(arguments).output()?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn opening_folder_does_not_wait_for_git_or_scan_descendants() -> Result<()> {
        let temp = tempfile::tempdir()?;
        fs::write(temp.path().join(".git"), "gitdir: /does/not/exist")?;
        fs::create_dir(temp.path().join("nested"))?;
        fs::write(temp.path().join("nested/hidden-from-first-level.txt"), "")?;
        let snapshot = open_folder(temp.path())?;
        assert_eq!(snapshot.root, temp.path().canonicalize()?);
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].path.file_name().unwrap(), "nested");
        Ok(())
    }

    #[test]
    fn lists_one_level_includes_ignored_files_and_keeps_dotfiles() -> Result<()> {
        let temp = tempfile::tempdir()?;
        fs::create_dir(temp.path().join("src"))?;
        fs::write(temp.path().join("src/nested.rs"), "")?;
        fs::create_dir(temp.path().join(".git"))?;
        fs::write(temp.path().join(".gitignore"), "ignored\n")?;
        fs::write(temp.path().join("ignored"), "")?;
        fs::write(temp.path().join("main.rs"), "")?;
        let entries = list_directory(temp.path())?;
        let names: Vec<_> = entries
            .iter()
            .map(|e| e.path.file_name().unwrap().to_string_lossy())
            .collect();
        assert_eq!(names, ["src", ".gitignore", "ignored", "main.rs"]);
        assert!(entries[0].is_dir);
        Ok(())
    }

    #[test]
    fn workspace_browsing_and_search_share_visibility_rules() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let outside = tempfile::tempdir()?;
        let root = workspace.path();
        fs::create_dir(root.join(".git"))?;
        fs::create_dir_all(root.join("nested/.git"))?;
        fs::write(root.join(".gitignore"), "needle-ignored.txt\n")?;
        fs::write(root.join(".needle-hidden.txt"), "needle\n")?;
        fs::write(root.join("needle-ignored.txt"), "needle\n")?;
        fs::write(root.join("nested/.git/needle-internal.txt"), "needle\n")?;
        fs::write(root.join("nested/needle-visible.txt"), "needle\n")?;
        fs::write(outside.path().join("needle-outside.txt"), "needle\n")?;
        std::os::unix::fs::symlink(outside.path(), root.join("linked"))?;

        let entries = list_directory(root)?;
        assert!(
            entries
                .iter()
                .any(|entry| entry.path == root.join("linked") && entry.is_dir)
        );
        let expected = [
            root.join(".needle-hidden.txt"),
            root.join("needle-ignored.txt"),
            root.join("nested/needle-visible.txt"),
        ];
        assert_eq!(search_files(root, "needle"), expected);
        let page = crate::content_search::search(
            &[root.to_path_buf()],
            "needle",
            0,
            &crate::work::Cancellation::default(),
        )?;
        let paths: Vec<_> = page.matches.into_iter().map(|hit| hit.path).collect();
        assert_eq!(
            paths,
            [
                root.join(".gitignore"),
                expected[0].clone(),
                expected[1].clone(),
                expected[2].clone()
            ]
        );
        Ok(())
    }

    #[test]
    fn workspace_search_matches_all_terms_in_any_order() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let root = workspace.path();
        let matching = root.join("Arche/notes-SSH.txt");
        fs::create_dir(root.join("Arche"))?;
        fs::write(
            &matching,
            "intro\nssh via arche\narche only\nssh only\narche and ssh\n",
        )?;
        fs::write(root.join("ssh-only.txt"), "ssh\n")?;
        let cancel = crate::work::Cancellation::default();
        for query in ["ssh arche", "arche  ssh", "ssh arche ssh"] {
            assert_eq!(search_files(root, query), [matching.clone()]);
            let page = crate::content_search::search(&[root.to_path_buf()], query, 0, &cancel)?;
            let hits: Vec<_> = page
                .matches
                .iter()
                .map(|hit| {
                    (
                        hit.path.as_path(),
                        hit.line,
                        hit.offset,
                        hit.snippet.as_str(),
                    )
                })
                .collect();
            assert_eq!(
                hits,
                [
                    (matching.as_path(), 2, 6, "ssh via arche"),
                    (matching.as_path(), 5, 40, "arche and ssh"),
                ]
            );
        }
        Ok(())
    }

    #[test]
    fn directory_symlinks_do_not_create_recursive_trees() -> Result<()> {
        let temp = tempfile::tempdir()?;
        std::os::unix::fs::symlink(temp.path(), temp.path().join("loop"))?;
        let entries = list_directory(temp.path())?;
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_symlink);
        assert!(entries[0].is_dir);
        assert_eq!(entries[0].path, temp.path().join("loop"));
        let children = list_directory(&entries[0].path)?;
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].path, temp.path().join("loop/loop"));
        Ok(())
    }
}
