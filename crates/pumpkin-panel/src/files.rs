use rand::RngExt;
use serde::Serialize;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

pub const MAX_TEXT_READ_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Serialize)]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Serialize)]
pub struct PluginEntry {
    pub name: String,
    pub file_name: String,
    pub size: u64,
    pub enabled: bool,
}

/// Resolves a user-supplied relative path inside `root`, rejecting absolute paths,
/// parent directory traversal (`..`), Windows drive prefixes, and symlink escapes.
pub fn resolve_sandboxed_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let canonical_root = root
        .canonicalize()
        .map_err(|e| format!("Failed to resolve server root: {e}"))?;

    let trimmed = rel.trim().trim_start_matches(['/', '\\']);
    let mut joined = canonical_root.clone();

    if !trimmed.is_empty() {
        for comp in Path::new(trimmed).components() {
            match comp {
                Component::Normal(seg) => joined.push(seg),
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err("Path escapes server directory".to_string());
                }
            }
        }
    }

    // Check existing ancestor canonicalization to block symlink escape.
    let mut check = joined.as_path();
    while !check.exists() {
        let Some(parent) = check.parent() else {
            return Err("Invalid path".to_string());
        };
        check = parent;
    }
    let canonical_existing = check
        .canonicalize()
        .map_err(|e| format!("Failed to resolve path: {e}"))?;
    if !canonical_existing.starts_with(&canonical_root) {
        return Err("Symlink target escapes server directory".to_string());
    }

    Ok(joined)
}

/// Resolves a user-supplied relative path inside `root` and rejects the server root itself.
pub fn resolve_sandboxed_non_root_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let canonical_root = root
        .canonicalize()
        .map_err(|e| format!("Failed to resolve server root: {e}"))?;
    let resolved = resolve_sandboxed_path(root, rel)?;
    if resolved == canonical_root {
        return Err("Deleting the server root directory is not allowed".to_string());
    }
    Ok(resolved)
}

pub fn list_directory(root: &Path, rel: &str) -> Result<Vec<FileEntry>, String> {
    let dir = resolve_sandboxed_path(root, rel)?;
    if !dir.is_dir() {
        return Err("Target path is not a directory".to_string());
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|e| format!("Failed to resolve server root: {e}"))?;
    let mut entries = Vec::new();
    let rd = std::fs::read_dir(&dir).map_err(|e| format!("Failed to read directory: {e}"))?;
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let rel_path = path
            .strip_prefix(&canonical_root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        entries.push(FileEntry {
            name: entry.file_name().to_string_lossy().into_owned(),
            path: rel_path,
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
    Ok(entries)
}

pub fn read_text_file(root: &Path, rel: &str) -> Result<String, String> {
    let path = resolve_sandboxed_path(root, rel)?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("File not found: {e}"))?;
    if meta.is_dir() {
        return Err("Cannot read a directory as text".to_string());
    }
    if meta.len() > MAX_TEXT_READ_BYTES {
        return Err("File exceeds 2 MiB text preview limit".to_string());
    }
    std::fs::read_to_string(&path).map_err(|e| format!("Failed to read UTF-8 file: {e}"))
}

pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| format!("Failed to create parent dir: {e}"))?;

    let file_name = path
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("file");
    let pid = std::process::id();
    let nonce: u64 = rand::rng().random();
    let tmp = parent.join(format!(".{file_name}.{pid}.{nonce:016x}.tmp"));

    {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("Failed to create temporary file: {e}"))?;
        if let Err(e) = file.write_all(bytes).and_then(|()| file.flush()) {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("Failed to write temporary file: {e}"));
        }
    }

    match std::fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            #[cfg(windows)]
            if path.exists() {
                let backup = parent.join(format!(".{file_name}.{pid}.{nonce:016x}.bak"));
                if std::fs::rename(path, &backup).is_ok() {
                    match std::fs::rename(&tmp, path) {
                        Ok(()) => {
                            let _ = std::fs::remove_file(&backup);
                            return Ok(());
                        }
                        Err(swap_err) => {
                            let _ = std::fs::rename(&backup, path);
                            let _ = std::fs::remove_file(&tmp);
                            return Err(format!("Failed to replace file: {swap_err}"));
                        }
                    }
                }
            }
            let _ = std::fs::remove_file(&tmp);
            Err(format!("Failed to replace file: {rename_err}"))
        }
    }
}

/// Deletes a file, directory, or symlink without ever following a symlink into `remove_dir_all`.
pub fn delete_path_no_follow(path: &Path) -> Result<(), String> {
    let meta =
        std::fs::symlink_metadata(path).map_err(|e| format!("Failed to read target metadata: {e}"))?;
    if meta.file_type().is_symlink() {
        #[cfg(windows)]
        {
            std::fs::remove_file(path)
                .or_else(|_| std::fs::remove_dir(path))
                .map_err(|e| format!("Failed to remove symlink: {e}"))
        }
        #[cfg(not(windows))]
        {
            std::fs::remove_file(path).map_err(|e| format!("Failed to remove symlink: {e}"))
        }
    } else if meta.is_dir() {
        std::fs::remove_dir_all(path).map_err(|e| format!("Failed to remove directory: {e}"))
    } else {
        std::fs::remove_file(path).map_err(|e| format!("Failed to remove file: {e}"))
    }
}

pub fn list_plugins(root: &Path) -> Result<Vec<PluginEntry>, String> {
    let plugins_dir = root.join("plugins");
    if !plugins_dir.exists() {
        return Ok(Vec::new());
    }

    // Read overrides from pumpkin.toml to determine enabled state.
    let overrides = crate::config_api::read_plugin_overrides(root);
    let mut list = Vec::new();
    let rd = std::fs::read_dir(&plugins_dir)
        .map_err(|e| format!("Failed to read plugins directory: {e}"))?;
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let file_name = entry.file_name().to_string_lossy().into_owned();
        let is_plugin = path.extension().is_some_and(|ext| {
            ext.eq_ignore_ascii_case("wasm")
                || ext.eq_ignore_ascii_case("dll")
                || ext.eq_ignore_ascii_case("so")
                || ext.eq_ignore_ascii_case("dylib")
        });
        if !is_plugin {
            continue;
        }
        let name = path
            .file_stem()
            .map_or_else(|| file_name.clone(), |s| s.to_string_lossy().into_owned());
        let size = entry.metadata().map_or(0, |m| m.len());
        let enabled = overrides.get(&name).copied().unwrap_or(true);
        list.push(PluginEntry {
            name,
            file_name,
            size,
            enabled,
        });
    }
    list.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_blocks_traversal_and_absolute_paths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ok.txt"), "hello").unwrap();

        assert!(resolve_sandboxed_path(dir.path(), "ok.txt").is_ok());
        assert!(resolve_sandboxed_path(dir.path(), "../outside.txt").is_err());
        assert!(resolve_sandboxed_path(dir.path(), "sub/../../outside.txt").is_err());
        #[cfg(windows)]
        assert!(resolve_sandboxed_path(dir.path(), "C:\\Windows\\win.ini").is_err());
    }

    #[test]
    fn sandbox_non_root_rejects_root_aliases_and_allows_subpaths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("ok.txt"), "hello").unwrap();
        std::fs::create_dir_all(dir.path().join("sub")).unwrap();

        for alias in ["", "   ", ".", "/", "./", "///", "\\", "/./"] {
            assert!(
                resolve_sandboxed_non_root_path(dir.path(), alias).is_err(),
                "expected root alias '{alias}' to be rejected"
            );
        }

        assert!(resolve_sandboxed_non_root_path(dir.path(), "ok.txt").is_ok());
        assert!(resolve_sandboxed_non_root_path(dir.path(), "sub/nested.txt").is_ok());
    }

    #[test]
    fn write_bytes_atomic_preserves_distinct_extensions_and_cleans_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let toml_path = dir.path().join("config.toml");
        let json_path = dir.path().join("config.json");

        write_bytes_atomic(&toml_path, b"v1").unwrap();
        write_bytes_atomic(&json_path, b"{\"ok\":true}").unwrap();
        write_bytes_atomic(&toml_path, b"v2").unwrap();

        assert_eq!(std::fs::read(&toml_path).unwrap(), b"v2");
        assert_eq!(std::fs::read(&json_path).unwrap(), b"{\"ok\":true}");

        let leftover_tmp: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover_tmp.is_empty());
    }

    #[test]
    fn delete_path_no_follow_handles_files_dirs_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        std::fs::write(&file, b"hi").unwrap();
        delete_path_no_follow(&file).unwrap();
        assert!(!file.exists());

        let subdir = dir.path().join("sub");
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::write(subdir.join("inner.txt"), b"data").unwrap();

        let target_dir = dir.path().join("target_dir");
        std::fs::create_dir_all(&target_dir).unwrap();
        let sentinel = target_dir.join("keep.txt");
        std::fs::write(&sentinel, b"must-survive").unwrap();

        let link_path = dir.path().join("dir_link");
        #[cfg(unix)]
        let link_created = std::os::unix::fs::symlink(&target_dir, &link_path).is_ok();
        #[cfg(windows)]
        let link_created = std::os::windows::fs::symlink_dir(&target_dir, &link_path).is_ok();

        if link_created {
            delete_path_no_follow(&link_path).unwrap();
            assert!(!link_path.exists());
            assert!(sentinel.exists(), "target directory must not be deleted");
        }

        delete_path_no_follow(&subdir).unwrap();
        assert!(!subdir.exists());
    }
}
