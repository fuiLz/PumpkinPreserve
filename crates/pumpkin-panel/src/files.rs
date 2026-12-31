use rand::RngExt;
use serde::Serialize;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::path::{Component, Path, PathBuf};

pub const MAX_TEXT_READ_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_TEXT_WRITE_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_ATOMIC_WRITE_BYTES: usize = 256 * 1024 * 1024;
pub const MAX_DIR_ENTRIES: usize = 10_000;

const MAX_REL_PATH_LEN: usize = 4096;
const MAX_SEGMENT_LEN: usize = 255;
const MAX_ATOMIC_TMP_RETRIES: usize = 8;

const BLOCKED_UPLOAD_EXTENSIONS: &[&str] = &[
    "exe", "msi", "msp", "com", "scr", "pif", "bat", "cmd", "ps1", "vbs", "vbe", "hta", "cpl",
    "reg", "sh", "bash", "zsh", "command",
];

const NATIVE_PLUGIN_EXTENSIONS: &[&str] = &["dll", "so", "dylib"];

const TEXT_UPLOAD_EXTENSIONS: &[&str] = &[
    "toml",
    "json",
    "txt",
    "properties",
    "yml",
    "yaml",
    "cfg",
    "conf",
    "ini",
    "md",
    "log",
];

const PROTECTED_UPLOAD_FILES: &[&str] = &[
    "pumpkin.toml",
    "pumpkin.toml.bak",
    ".restore_pending.json",
];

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

#[cfg(windows)]
fn is_symlink_or_reparse(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

#[cfg(not(windows))]
fn is_symlink_or_reparse(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

fn is_windows_reserved_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or(segment);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Validates a single path segment against traversal, control characters, NTFS ADS/drive colons,
/// Windows reserved device names, and illegal filename characters.
pub fn validate_path_segment(segment: &str) -> Result<(), String> {
    if segment.is_empty() || segment == "." || segment == ".." {
        return Err("Invalid path segment".to_string());
    }
    if segment.len() > MAX_SEGMENT_LEN {
        return Err("Path segment exceeds maximum length".to_string());
    }
    if segment.chars().any(char::is_control) {
        return Err("Path contains illegal control characters".to_string());
    }
    if segment
        .chars()
        .any(|c| matches!(c, ':' | '<' | '>' | '"' | '|' | '?' | '*' | '/' | '\\'))
    {
        return Err("Path contains illegal filename characters".to_string());
    }
    if segment.ends_with('.') || segment.ends_with(' ') {
        return Err("Filename cannot end with a dot or space".to_string());
    }
    if is_windows_reserved_name(segment) {
        return Err("Reserved system filename is not allowed".to_string());
    }
    let mut components = Path::new(segment).components();
    if !matches!(components.next(), Some(Component::Normal(_))) || components.next().is_some() {
        return Err("Invalid path segment".to_string());
    }
    Ok(())
}

/// Validates an uploaded file's leaf filename against illegal characters, reserved names,
/// and blocked OS executable/script extensions.
pub fn validate_upload_filename(file_name: &str) -> Result<(), String> {
    if file_name.starts_with(' ') || file_name.ends_with(' ') {
        return Err("Upload filename cannot have leading or trailing spaces".to_string());
    }
    validate_path_segment(file_name)?;
    if let Some(ext) = Path::new(file_name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
    {
        let ext_lower = ext.to_ascii_lowercase();
        if BLOCKED_UPLOAD_EXTENSIONS.contains(&ext_lower.as_str()) {
            return Err(format!("Uploading '.{ext_lower}' files is not permitted"));
        }
    }
    Ok(())
}

fn parse_relative_segments(rel: &str) -> Result<Vec<&str>, String> {
    if rel.len() > MAX_REL_PATH_LEN {
        return Err("Path exceeds maximum length".to_string());
    }
    if rel.chars().any(char::is_control) {
        return Err("Path contains illegal control characters".to_string());
    }
    if rel.trim().is_empty() {
        return Ok(Vec::new());
    }
    if rel.starts_with('/') || rel.starts_with('\\') {
        return Err("Absolute paths are not allowed".to_string());
    }

    let mut segments = Vec::new();
    for seg in rel.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err("Path escapes server directory".to_string());
        }
        validate_path_segment(seg)?;
        segments.push(seg);
    }
    Ok(segments)
}

/// Validates an upload target path, filename, size cap, and basic content safety.
pub fn validate_upload_content(rel_path: &str, bytes: &[u8], max_bytes: u64) -> Result<(), String> {
    if bytes.len() as u64 > max_bytes {
        return Err(format!("File exceeds upload limit ({max_bytes} bytes)"));
    }
    if bytes.len() > MAX_ATOMIC_WRITE_BYTES {
        return Err("File exceeds maximum supported write size".to_string());
    }

    let segments = parse_relative_segments(rel_path)?;
    let Some(&leaf) = segments.last() else {
        return Err("Upload path must include a filename".to_string());
    };
    validate_upload_filename(leaf)?;

    let leaf_lower = leaf.to_ascii_lowercase();
    if PROTECTED_UPLOAD_FILES.contains(&leaf_lower.as_str()) {
        return Err(format!(
            "Direct upload over protected file '{leaf}' is not permitted"
        ));
    }

    if let Some(ext) = Path::new(leaf).extension().and_then(std::ffi::OsStr::to_str) {
        let ext_lower = ext.to_ascii_lowercase();
        if NATIVE_PLUGIN_EXTENSIONS.contains(&ext_lower.as_str())
            && !segments
                .first()
                .is_some_and(|first| first.eq_ignore_ascii_case("plugins"))
        {
            return Err(format!(
                "Native '.{ext_lower}' binaries may only be uploaded into the plugins/ directory"
            ));
        }
        if ext_lower == "wasm" && !bytes.starts_with(b"\0asm") {
            return Err("Invalid WebAssembly (.wasm) file header".to_string());
        }
        if TEXT_UPLOAD_EXTENSIONS.contains(&ext_lower.as_str()) {
            if bytes.contains(&0) {
                return Err("Text file upload must not contain NUL bytes".to_string());
            }
            if std::str::from_utf8(bytes).is_err() {
                return Err("Text file upload must be valid UTF-8".to_string());
            }
        }
    }

    Ok(())
}

fn resolve_sandboxed_internal(
    root: &Path,
    rel: &str,
    follow_final_symlink: bool,
) -> Result<(PathBuf, PathBuf), String> {
    let canonical_root = root
        .canonicalize()
        .map_err(|e| format!("Failed to resolve server root: {e}"))?;
    let segments = parse_relative_segments(rel)?;

    let mut current = canonical_root.clone();
    let mut nonexistent_tail = false;

    for (idx, seg) in segments.iter().enumerate() {
        let is_last = idx + 1 == segments.len();
        current.push(seg);

        if nonexistent_tail {
            continue;
        }

        match std::fs::symlink_metadata(&current) {
            Ok(meta) => {
                let is_link = is_symlink_or_reparse(&meta);
                if is_last && !follow_final_symlink && is_link {
                    continue;
                }
                match current.canonicalize() {
                    Ok(canon) => {
                        if !canon.starts_with(&canonical_root) {
                            return Err("Symlink target escapes server directory".to_string());
                        }
                        current = canon;
                    }
                    Err(err) => {
                        if is_link {
                            return Err(
                                "Symlink target is broken or escapes server directory".to_string()
                            );
                        }
                        return Err(format!("Failed to resolve path: {err}"));
                    }
                }
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                nonexistent_tail = true;
            }
            Err(err) => {
                return Err(format!("Failed to inspect path: {err}"));
            }
        }
    }

    if !current.starts_with(&canonical_root) {
        return Err("Path escapes server directory".to_string());
    }

    Ok((canonical_root, current))
}

/// Resolves a user-supplied relative path inside `root`.
///
/// Rejects absolute paths, parent directory traversal (`..`), Windows drive prefixes,
/// reserved names, and symlink/junction escapes (including dangling symlinks and
/// non-existent leaf paths).
pub fn resolve_sandboxed_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    resolve_sandboxed_internal(root, rel, true).map(|(_, resolved)| resolved)
}

/// Resolves a user-supplied relative path inside `root` and rejects the server root itself.
///
/// When the final path segment is a symlink/junction inside a verified directory, the link path
/// itself is returned without dereferencing so callers like `delete_path_no_follow` unlink only
/// the link and never its target.
pub fn resolve_sandboxed_non_root_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let (canonical_root, resolved) = resolve_sandboxed_internal(root, rel, false)?;
    if resolved == canonical_root {
        return Err("Operation on the server root directory is not allowed".to_string());
    }
    Ok(resolved)
}

pub fn list_directory(root: &Path, rel: &str) -> Result<Vec<FileEntry>, String> {
    let (canonical_root, dir) = resolve_sandboxed_internal(root, rel, true)?;
    if !dir.is_dir() {
        return Err("Target path is not a directory".to_string());
    }
    let mut entries = Vec::new();
    let rd = std::fs::read_dir(&dir).map_err(|e| format!("Failed to read directory: {e}"))?;
    for entry in rd.flatten() {
        if entries.len() >= MAX_DIR_ENTRIES {
            break;
        }
        let path = entry.path();
        let Ok(sym_meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let meta = if is_symlink_or_reparse(&sym_meta) {
            let Ok(canon) = path.canonicalize() else {
                continue;
            };
            if !canon.starts_with(&canonical_root) {
                continue;
            }
            let Ok(target_meta) = std::fs::metadata(&canon) else {
                continue;
            };
            target_meta
        } else {
            sym_meta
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

/// Reads a UTF-8 text file inside `root` with bounded I/O capped at `MAX_TEXT_READ_BYTES`.
pub fn read_text_file(root: &Path, rel: &str) -> Result<String, String> {
    let path = resolve_sandboxed_path(root, rel)?;
    read_text_file_bounded(&path, MAX_TEXT_READ_BYTES)
}

pub(crate) fn read_text_file_bounded(path: &Path, max_bytes: u64) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("File not found: {e}"))?;
    let meta = file
        .metadata()
        .map_err(|e| format!("Failed to inspect file: {e}"))?;
    if meta.is_dir() {
        return Err("Cannot read a directory as text".to_string());
    }
    if !meta.is_file() {
        return Err("Target path is not a regular file".to_string());
    }
    if meta.len() > max_bytes {
        return Err(format!("File exceeds {max_bytes}-byte text limit"));
    }
    let initial_cap = usize::try_from(meta.len().min(max_bytes)).unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_cap);
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed to read file: {e}"))?;
    if buf.len() as u64 > max_bytes {
        return Err(format!("File exceeds {max_bytes}-byte text limit"));
    }
    String::from_utf8(buf).map_err(|e| format!("Failed to read UTF-8 file: {e}"))
}

/// Atomically writes `bytes` to `path` via a unique temporary file in the same directory.
pub fn write_bytes_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_bytes_atomic_with_limit(path, bytes, MAX_ATOMIC_WRITE_BYTES, true)
}

/// Atomically writes `bytes` to `path` only if `path` does not already exist.
pub fn write_bytes_atomic_no_overwrite(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_bytes_atomic_with_limit(path, bytes, MAX_ATOMIC_WRITE_BYTES, false)
}

/// Atomically writes `bytes` to `path` enforcing a byte cap and optional overwrite protection.
pub fn write_bytes_atomic_with_limit(
    path: &Path,
    bytes: &[u8],
    max_bytes: usize,
    allow_overwrite: bool,
) -> Result<(), String> {
    let effective_limit = max_bytes.min(MAX_ATOMIC_WRITE_BYTES);
    if bytes.len() > effective_limit {
        return Err(format!(
            "Write payload exceeds limit ({effective_limit} bytes)"
        ));
    }
    let Some(file_name) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
        return Err("Target path must include a valid UTF-8 filename".to_string());
    };
    if file_name.is_empty() {
        return Err("Target filename cannot be empty".to_string());
    }

    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) {
                return Err("Refusing to overwrite symlink".to_string());
            }
            if meta.is_dir() {
                return Err("Refusing to overwrite directory".to_string());
            }
            if !allow_overwrite {
                return Err("Target file already exists; overwrite is disabled".to_string());
            }
        }
        Err(err) if err.kind() == ErrorKind::NotFound => {}
        Err(err) => {
            return Err(format!("Failed to inspect target file: {err}"));
        }
    }

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|e| format!("Failed to create parent dir: {e}"))?;

    let pid = std::process::id();
    let (tmp, nonce) = create_unique_temp_file(parent, file_name, pid, bytes)?;

    if !allow_overwrite {
        return place_without_overwrite(&tmp, path, bytes);
    }

    replace_atomically(&tmp, path, parent, file_name, pid, nonce)
}

fn create_unique_temp_file(
    parent: &Path,
    file_name: &str,
    pid: u32,
    bytes: &[u8],
) -> Result<(PathBuf, u64), String> {
    let mut rng = rand::rng();
    for _ in 0..MAX_ATOMIC_TMP_RETRIES {
        let nonce: u64 = rng.random();
        let tmp = parent.join(format!(".{file_name}.{pid}.{nonce:016x}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(mut file) => {
                if let Err(e) = file
                    .write_all(bytes)
                    .and_then(|()| file.flush())
                    .and_then(|()| file.sync_all())
                {
                    drop(file);
                    let _ = std::fs::remove_file(&tmp);
                    return Err(format!("Failed to write temporary file: {e}"));
                }
                return Ok((tmp, nonce));
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(format!("Failed to create temporary file: {err}"));
            }
        }
    }
    Err("Failed to allocate unique temporary filename".to_string())
}

fn place_without_overwrite(tmp: &Path, target: &Path, bytes: &[u8]) -> Result<(), String> {
    match std::fs::hard_link(tmp, target) {
        Ok(()) => {
            let _ = std::fs::remove_file(tmp);
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => {
            let _ = std::fs::remove_file(tmp);
            Err("Target file already exists; overwrite is disabled".to_string())
        }
        Err(err) if matches!(err.kind(), ErrorKind::Unsupported | ErrorKind::PermissionDenied) => {
            let _ = std::fs::remove_file(tmp);
            match OpenOptions::new().write(true).create_new(true).open(target) {
                Ok(mut file) => {
                    if let Err(write_err) = file
                        .write_all(bytes)
                        .and_then(|()| file.flush())
                        .and_then(|()| file.sync_all())
                    {
                        drop(file);
                        let _ = std::fs::remove_file(target);
                        return Err(format!("Failed to write file: {write_err}"));
                    }
                    Ok(())
                }
                Err(open_err) if open_err.kind() == ErrorKind::AlreadyExists => {
                    Err("Target file already exists; overwrite is disabled".to_string())
                }
                Err(open_err) => Err(format!("Failed to create target file: {open_err}")),
            }
        }
        Err(err) => {
            let _ = std::fs::remove_file(tmp);
            Err(format!("Failed to place file safely: {err}"))
        }
    }
}

fn replace_atomically(
    tmp: &Path,
    path: &Path,
    parent: &Path,
    file_name: &str,
    pid: u32,
    nonce: u64,
) -> Result<(), String> {
    match std::fs::rename(tmp, path) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            #[cfg(windows)]
            if std::fs::symlink_metadata(path).is_ok() {
                let backup = parent.join(format!(".{file_name}.{pid}.{nonce:016x}.bak"));
                if std::fs::rename(path, &backup).is_ok() {
                    match std::fs::rename(tmp, path) {
                        Ok(()) => {
                            let _ = std::fs::remove_file(&backup);
                            return Ok(());
                        }
                        Err(swap_err) => {
                            let _ = std::fs::rename(&backup, path);
                            let _ = std::fs::remove_file(tmp);
                            return Err(format!("Failed to replace file: {swap_err}"));
                        }
                    }
                }
            }
            #[cfg(not(windows))]
            let _ = (parent, file_name, pid, nonce);
            let _ = std::fs::remove_file(tmp);
            Err(format!("Failed to replace file: {rename_err}"))
        }
    }
}

/// Validates and atomically writes a UTF-8 text file inside `root` with a 2 MiB safety cap.
pub fn write_text_file(root: &Path, rel: &str, content: &str) -> Result<(), String> {
    if content.len() > MAX_TEXT_WRITE_BYTES {
        return Err(format!(
            "Text content exceeds {MAX_TEXT_WRITE_BYTES}-byte limit"
        ));
    }
    let path = resolve_sandboxed_non_root_path(root, rel)?;
    write_bytes_atomic_with_limit(&path, content.as_bytes(), MAX_TEXT_WRITE_BYTES, true)
}

/// Validates filename, content, size cap, and path containment before writing an uploaded file.
pub fn write_uploaded_file(
    root: &Path,
    rel: &str,
    bytes: &[u8],
    max_bytes: u64,
    allow_overwrite: bool,
) -> Result<(), String> {
    validate_upload_content(rel, bytes, max_bytes)?;
    let path = resolve_sandboxed_non_root_path(root, rel)?;
    let limit = usize::try_from(max_bytes)
        .unwrap_or(usize::MAX)
        .min(MAX_ATOMIC_WRITE_BYTES);
    write_bytes_atomic_with_limit(&path, bytes, limit, allow_overwrite)
}

/// Safely creates a directory inside `root` after validating containment and rejecting symlinks.
pub fn create_sandboxed_dir(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let path = resolve_sandboxed_non_root_path(root, rel)?;
    if let Ok(meta) = std::fs::symlink_metadata(&path)
        && !meta.is_dir()
    {
        return Err("A non-directory already exists at target path".to_string());
    }
    std::fs::create_dir_all(&path).map_err(|e| format!("Failed to create directory: {e}"))?;
    Ok(path)
}

/// Deletes a file, directory, or symlink/junction without ever following a link into `remove_dir_all`.
pub fn delete_path_no_follow(path: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(path)
        .map_err(|e| format!("Failed to read target metadata: {e}"))?;
    if is_symlink_or_reparse(&meta) {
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
    let (canonical_root, plugins_dir) = resolve_sandboxed_internal(root, "plugins", true)?;
    if !plugins_dir.exists() {
        return Ok(Vec::new());
    }
    if !plugins_dir.is_dir() {
        return Ok(Vec::new());
    }

    // Read overrides from pumpkin.toml to determine enabled state.
    let overrides = crate::config_api::read_plugin_overrides(root);
    let mut list = Vec::new();
    let rd = std::fs::read_dir(&plugins_dir)
        .map_err(|e| format!("Failed to read plugins directory: {e}"))?;
    for entry in rd.flatten() {
        if list.len() >= MAX_DIR_ENTRIES {
            break;
        }
        let path = entry.path();
        let Ok(sym_meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let meta = if is_symlink_or_reparse(&sym_meta) {
            let Ok(canon) = path.canonicalize() else {
                continue;
            };
            if !canon.starts_with(&canonical_root) {
                continue;
            }
            let Ok(target_meta) = std::fs::metadata(&canon) else {
                continue;
            };
            target_meta
        } else {
            sym_meta
        };
        if !meta.is_file() {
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
        let size = meta.len();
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
        assert!(resolve_sandboxed_path(dir.path(), "sub/new_leaf.txt").is_ok());
        assert!(resolve_sandboxed_path(dir.path(), "../outside.txt").is_err());
        assert!(resolve_sandboxed_path(dir.path(), "sub/../../outside.txt").is_err());
        assert!(resolve_sandboxed_path(dir.path(), "sub\\..\\..\\outside.txt").is_err());
        assert!(resolve_sandboxed_path(dir.path(), "/etc/passwd").is_err());
        assert!(resolve_sandboxed_path(dir.path(), "\\Windows\\win.ini").is_err());
        assert!(resolve_sandboxed_path(dir.path(), "//server/share/file").is_err());
        assert!(resolve_sandboxed_path(dir.path(), "\\\\server\\share\\file").is_err());
        assert!(resolve_sandboxed_path(dir.path(), "C:\\Windows\\win.ini").is_err());
        assert!(resolve_sandboxed_path(dir.path(), "C:relative.txt").is_err());
    }

    #[test]
    fn sandbox_blocks_illegal_names_control_chars_ads_and_windows_reserved() {
        let dir = tempfile::tempdir().unwrap();

        for bad in [
            "bad\0name.txt",
            "bad\nname.txt",
            "file.txt:ads",
            "pumpkin.toml::$DATA",
            "CON",
            "nul.txt",
            "COM1.log",
            "lpt9.cfg",
            "trailing_dot.",
            "trailing_space ",
            "bad<name>.txt",
            "bad|name.txt",
            "bad?name.txt",
            "bad*name.txt",
        ] {
            assert!(
                resolve_sandboxed_path(dir.path(), bad).is_err(),
                "expected '{bad}' to be rejected"
            );
        }
    }

    #[test]
    fn sandbox_blocks_symlink_escape_and_dangling_symlinks() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "secret").unwrap();

        let escaping_dir_link = root.path().join("escape_dir");
        let escaping_file_link = root.path().join("escape_file");
        let dangling_link = root.path().join("dangling");
        let internal_dir = root.path().join("internal");
        std::fs::create_dir_all(&internal_dir).unwrap();
        std::fs::write(internal_dir.join("ok.txt"), "ok").unwrap();
        let internal_link = root.path().join("internal_link");

        #[cfg(unix)]
        let created_dir = std::os::unix::fs::symlink(outside.path(), &escaping_dir_link).is_ok();
        #[cfg(windows)]
        let created_dir =
            std::os::windows::fs::symlink_dir(outside.path(), &escaping_dir_link).is_ok();

        #[cfg(unix)]
        let created_file =
            std::os::unix::fs::symlink(outside.path().join("secret.txt"), &escaping_file_link)
                .is_ok();
        #[cfg(windows)]
        let created_file = std::os::windows::fs::symlink_file(
            outside.path().join("secret.txt"),
            &escaping_file_link,
        )
        .is_ok();

        #[cfg(unix)]
        let created_dangling =
            std::os::unix::fs::symlink(outside.path().join("does_not_exist.txt"), &dangling_link)
                .is_ok();
        #[cfg(windows)]
        let created_dangling = std::os::windows::fs::symlink_file(
            outside.path().join("does_not_exist.txt"),
            &dangling_link,
        )
        .is_ok();

        #[cfg(unix)]
        let created_internal = std::os::unix::fs::symlink(&internal_dir, &internal_link).is_ok();
        #[cfg(windows)]
        let created_internal =
            std::os::windows::fs::symlink_dir(&internal_dir, &internal_link).is_ok();

        if created_dir {
            assert!(resolve_sandboxed_path(root.path(), "escape_dir").is_err());
            assert!(resolve_sandboxed_path(root.path(), "escape_dir/secret.txt").is_err());
            assert!(resolve_sandboxed_path(root.path(), "escape_dir/new_file.txt").is_err());
            assert!(resolve_sandboxed_non_root_path(root.path(), "escape_dir/secret.txt").is_err());
            let entries = list_directory(root.path(), "").unwrap();
            assert!(!entries.iter().any(|e| e.name == "escape_dir"));
        }
        if created_file {
            assert!(resolve_sandboxed_path(root.path(), "escape_file").is_err());
            assert!(read_text_file(root.path(), "escape_file").is_err());
        }
        if created_dangling {
            assert!(resolve_sandboxed_path(root.path(), "dangling").is_err());
            assert!(resolve_sandboxed_path(root.path(), "dangling/child.txt").is_err());
        }
        if created_internal {
            assert!(resolve_sandboxed_path(root.path(), "internal_link/ok.txt").is_ok());
            assert!(resolve_sandboxed_path(root.path(), "internal_link/new_child.txt").is_ok());
            // Deleting an internal symlink resolves to the symlink itself, not the target directory.
            let del_path = resolve_sandboxed_non_root_path(root.path(), "internal_link").unwrap();
            assert_eq!(del_path.file_name().unwrap(), "internal_link");
            delete_path_no_follow(&del_path).unwrap();
            assert!(internal_dir.join("ok.txt").exists());
        }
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
    fn read_and_write_enforce_size_caps() {
        let dir = tempfile::tempdir().unwrap();
        let big_file = dir.path().join("big.txt");
        let over_limit = vec![b'a'; usize::try_from(MAX_TEXT_READ_BYTES).unwrap() + 1];
        std::fs::write(&big_file, &over_limit).unwrap();

        assert!(read_text_file(dir.path(), "big.txt").is_err());

        let exact_limit = "a".repeat(MAX_TEXT_WRITE_BYTES);
        assert!(write_text_file(dir.path(), "exact.txt", &exact_limit).is_ok());

        let too_large_text = "a".repeat(MAX_TEXT_WRITE_BYTES + 1);
        assert!(write_text_file(dir.path(), "too_large.txt", &too_large_text).is_err());
        assert!(!dir.path().join("too_large.txt").exists());

        assert!(
            write_bytes_atomic_with_limit(&dir.path().join("cap.bin"), b"123456", 4, true).is_err()
        );
    }

    #[test]
    fn upload_validation_blocks_illegal_names_extensions_and_overwrites() {
        let dir = tempfile::tempdir().unwrap();

        assert!(write_uploaded_file(dir.path(), "evil.exe", b"MZ", 1024, true).is_err());
        assert!(write_uploaded_file(dir.path(), "run.ps1", b"echo hi", 1024, true).is_err());
        assert!(write_uploaded_file(dir.path(), "run.sh", b"#!/bin/sh", 1024, true).is_err());
        assert!(write_uploaded_file(dir.path(), "hijack.dll", b"MZ", 1024, true).is_err());
        assert!(
            write_uploaded_file(dir.path(), "plugins/fake.wasm", b"not-wasm", 1024, true).is_err()
        );
        assert!(
            write_uploaded_file(dir.path(), "notes.txt", b"bad\0nul", 1024, true).is_err()
        );
        assert!(
            write_uploaded_file(dir.path(), "pumpkin.toml", b"tps = 20.0\n", 1024, true).is_err()
        );

        assert!(
            write_uploaded_file(dir.path(), "plugins/good.wasm", b"\0asm\x01\0\0\0", 1024, false)
                .is_ok()
        );
        assert!(
            write_uploaded_file(dir.path(), "plugins/native.dll", b"binary", 1024, false).is_ok()
        );

        // No-overwrite guard prevents accidental overwrite
        assert!(
            write_uploaded_file(dir.path(), "notes.txt", b"first", 1024, false).is_ok()
        );
        assert!(
            write_uploaded_file(dir.path(), "notes.txt", b"second", 1024, false).is_err()
        );
        assert_eq!(std::fs::read(dir.path().join("notes.txt")).unwrap(), b"first");
        assert!(
            write_uploaded_file(dir.path(), "notes.txt", b"second", 1024, true).is_ok()
        );
        assert_eq!(std::fs::read(dir.path().join("notes.txt")).unwrap(), b"second");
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

        // Reject overwriting a directory
        let sub = dir.path().join("existing_dir");
        std::fs::create_dir_all(&sub).unwrap();
        assert!(write_bytes_atomic(&sub, b"nope").is_err());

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
