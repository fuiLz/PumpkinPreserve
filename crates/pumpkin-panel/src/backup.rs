use rand::RngExt;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use time::OffsetDateTime;
use zip::write::SimpleFileOptions;

const RESTORE_MARKER_FILE: &str = ".restore_pending.json";
const MAX_ARCHIVE_ENTRIES: usize = 100_000;
const MAX_RESTORE_UNCOMPRESSED_BYTES: u64 = 32 * 1024 * 1024 * 1024; // 32 GiB
const RESERVED_WORLD_NAMES: &[&str] = &[
    "backups",
    "plugins",
    "logs",
    "config",
    "mods",
    "libraries",
    "versions",
    "cache",
    "crash-reports",
    ".git",
];

#[derive(Serialize)]
pub struct BackupEntry {
    pub name: String,
    pub size: u64,
    pub modified_unix: u64,
}

#[derive(Serialize, Deserialize)]
struct PendingRestore {
    backup_file: String,
    world_name: String,
}

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    const fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn defuse(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(ref path) = self.path {
            let _ = std::fs::remove_file(path);
        }
    }
}

struct TempDirGuard {
    path: Option<PathBuf>,
}

impl TempDirGuard {
    const fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn defuse(&mut self) {
        self.path = None;
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        if let Some(ref path) = self.path {
            let _ = crate::files::delete_path_no_follow(path);
        }
    }
}

fn is_safe_single_segment(name: &str) -> bool {
    if name.is_empty()
        || name == "."
        || name.contains("..")
        || name.contains(['/', '\\', '\0', ':'])
    {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

fn is_safe_world_name(name: &str) -> bool {
    is_safe_single_segment(name)
        && !name.starts_with('.')
        && !RESERVED_WORLD_NAMES
            .iter()
            .any(|reserved| reserved.eq_ignore_ascii_case(name))
}

fn is_valid_backup_filename(name: &str) -> bool {
    is_safe_single_segment(name)
        && !name.starts_with('.')
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
}

const fn is_zip_symlink(unix_mode: Option<u32>) -> bool {
    match unix_mode {
        Some(mode) => (mode & 0o17_0000) == 0o12_0000,
        None => false,
    }
}

fn validate_zip_entry_path(raw_name: &str, enclosed: Option<&Path>) -> Result<PathBuf, String> {
    if raw_name.is_empty()
        || raw_name.contains(['\0', '\\', ':'])
        || raw_name.starts_with('/')
    {
        return Err(format!("Backup archive contains unsafe path '{raw_name}'"));
    }
    let Some(path) = enclosed else {
        return Err(format!("Backup archive contains unsafe path '{raw_name}'"));
    };

    let mut normalized = PathBuf::new();
    let mut count = 0usize;
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => {
                let Some(seg_str) = seg.to_str() else {
                    return Err("Backup archive contains non-UTF-8 path".to_string());
                };
                if seg_str.is_empty()
                    || seg_str == "."
                    || seg_str == ".."
                    || seg_str.contains(['/', '\\', '\0', ':'])
                {
                    return Err(format!("Backup archive contains unsafe path '{raw_name}'"));
                }
                normalized.push(seg);
                count += 1;
            }
            Component::CurDir | Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Backup archive contains unsafe path '{raw_name}'"));
            }
        }
    }

    if count == 0 {
        return Err(format!("Backup archive contains empty path '{raw_name}'"));
    }
    Ok(normalized)
}

fn validate_world_and_backup_disjoint(
    root: &Path,
    backup_dir: &Path,
    world_name: &str,
) -> Result<PathBuf, String> {
    if !is_safe_world_name(world_name) {
        return Err(format!("Invalid or reserved world name '{world_name}'"));
    }
    let canonical_root = root
        .canonicalize()
        .map_err(|e| format!("Failed to resolve server root: {e}"))?;
    let canonical_backup = backup_dir
        .canonicalize()
        .map_err(|e| format!("Failed to resolve backup directory: {e}"))?;
    if !canonical_backup.starts_with(&canonical_root) {
        return Err("Backup directory escapes server root".to_string());
    }

    let world_dir = canonical_root.join(world_name);
    if world_dir == canonical_root
        || world_dir == canonical_backup
        || canonical_backup.starts_with(&world_dir)
        || world_dir.starts_with(&canonical_backup)
    {
        return Err(
            "Refusing to operate on a world directory that overlaps server root or backup directory"
                .to_string(),
        );
    }

    if let Ok(meta) = std::fs::symlink_metadata(&world_dir) {
        if meta.file_type().is_symlink() {
            return Err("Refusing to operate on a symlinked world directory".to_string());
        }
        if !meta.is_dir() {
            return Err("Target world path exists and is not a directory".to_string());
        }
    }

    Ok(world_dir)
}

pub fn backup_dir_path(root: &Path, backup_dir: &str) -> Result<PathBuf, String> {
    let dir = crate::files::resolve_sandboxed_path(root, backup_dir)?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("Failed to create backup dir: {e}"))?;
    Ok(dir)
}

pub fn list_backups(root: &Path, backup_dir: &str) -> Result<Vec<BackupEntry>, String> {
    let dir = backup_dir_path(root, backup_dir)?;
    let mut entries = Vec::new();
    let rd = std::fs::read_dir(&dir).map_err(|e| format!("Failed to list backups: {e}"))?;
    for entry in rd.flatten() {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !is_valid_backup_filename(&name) {
            continue;
        }
        let modified_unix = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        entries.push(BackupEntry {
            name,
            size: meta.len(),
            modified_unix,
        });
    }
    entries.sort_by_key(|a| std::cmp::Reverse(a.modified_unix));
    Ok(entries)
}

fn create_unique_temp_file(dir: &Path, base_name: &str) -> Result<(PathBuf, File), String> {
    let pid = std::process::id();
    for _ in 0..16 {
        let nonce: u64 = rand::rng().random();
        let tmp_path = dir.join(format!(".{base_name}.{pid}.{nonce:016x}.tmp"));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
        {
            Ok(file) => return Ok((tmp_path, file)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("Failed to create temporary backup file: {err}")),
        }
    }
    Err("Failed to allocate unique temporary backup file".to_string())
}

fn create_unique_staging_dir(root: &Path, world_name: &str) -> Result<PathBuf, String> {
    let pid = std::process::id();
    for _ in 0..16 {
        let nonce: u64 = rand::rng().random();
        let staging = root.join(format!(".{world_name}.restoring.{pid}.{nonce:016x}"));
        match std::fs::create_dir(&staging) {
            Ok(()) => return Ok(staging),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(format!("Failed to create restore staging dir: {err}")),
        }
    }
    Err("Failed to allocate unique restore staging directory".to_string())
}

fn unique_previous_world_path(root: &Path, world_name: &str) -> PathBuf {
    let now = OffsetDateTime::now_utc().unix_timestamp();
    let base = format!("{world_name}.before_restore-{now}");
    let mut candidate = root.join(&base);
    let mut suffix: u32 = 1;
    while std::fs::symlink_metadata(&candidate).is_ok() {
        candidate = root.join(format!("{base}-{suffix}"));
        suffix = suffix.saturating_add(1);
    }
    candidate
}

pub fn create_world_backup(
    root: &Path,
    world_name: &str,
    backup_dir: &str,
    max_backups: usize,
) -> Result<BackupEntry, String> {
    let dir = backup_dir_path(root, backup_dir)?;
    let world_dir = validate_world_and_backup_disjoint(root, &dir, world_name)?;
    if !world_dir.is_dir() {
        return Err(format!(
            "World directory '{}' not found",
            world_dir.display()
        ));
    }

    let now = OffsetDateTime::now_utc();
    let stamp = format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}",
        now.year(),
        now.month() as u8,
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    );
    let base_name = format!("{world_name}-{stamp}");
    let (tmp_path, file) = create_unique_temp_file(&dir, &base_name)?;
    let mut tmp_guard = TempFileGuard::new(tmp_path.clone());

    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    add_dir_recursive(&world_dir, &world_dir, &mut zip, options)?;
    let mut finished_file = zip
        .finish()
        .map_err(|e| format!("Failed to finalize backup archive: {e}"))?;
    finished_file
        .flush()
        .and_then(|()| finished_file.sync_all())
        .map_err(|e| format!("Failed to sync backup archive to disk: {e}"))?;
    drop(finished_file);

    let (file_name, zip_path) = rename_temp_to_unique_zip(&dir, &base_name, &tmp_path)?;
    tmp_guard.defuse();

    rotate_backups(&dir, max_backups);

    let meta = std::fs::metadata(&zip_path).map_err(|e| format!("Failed to stat backup: {e}"))?;
    let modified_unix = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs());

    Ok(BackupEntry {
        name: file_name,
        size: meta.len(),
        modified_unix,
    })
}

fn rename_temp_to_unique_zip(
    dir: &Path,
    base_name: &str,
    tmp_path: &Path,
) -> Result<(String, PathBuf), String> {
    let mut suffix: u32 = 0;
    for _ in 0..1024 {
        let file_name = if suffix == 0 {
            format!("{base_name}.zip")
        } else {
            format!("{base_name}-{suffix}.zip")
        };
        let zip_path = dir.join(&file_name);
        if std::fs::symlink_metadata(&zip_path).is_ok() {
            suffix = suffix.saturating_add(1);
            continue;
        }
        match std::fs::rename(tmp_path, &zip_path) {
            Ok(()) => return Ok((file_name, zip_path)),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                suffix = suffix.saturating_add(1);
            }
            Err(err) => {
                return Err(format!("Failed to move backup archive into place: {err}"));
            }
        }
    }
    Err("Failed to allocate unique destination backup filename".to_string())
}

fn add_dir_recursive(
    base: &Path,
    current: &Path,
    zip: &mut zip::ZipWriter<File>,
    options: SimpleFileOptions,
) -> Result<(), String> {
    let rd = std::fs::read_dir(current).map_err(|e| format!("Failed to read world dir: {e}"))?;
    let mut buf = vec![0u8; 64 * 1024].into_boxed_slice();
    for entry_res in rd {
        let entry =
            entry_res.map_err(|e| format!("Failed to read world directory entry: {e}"))?;
        let file_type = entry
            .file_type()
            .map_err(|e| format!("Failed to inspect world entry type: {e}"))?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if std::fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_symlink()) {
            continue;
        }
        let Ok(rel) = path.strip_prefix(base) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if file_type.is_dir() {
            zip.add_directory(format!("{rel_str}/"), options)
                .map_err(|e| format!("Failed to add directory '{rel_str}' to zip: {e}"))?;
            add_dir_recursive(base, &path, zip, options)?;
        } else if file_type.is_file() {
            zip.start_file(&rel_str, options)
                .map_err(|e| format!("Failed to add {rel_str} to zip: {e}"))?;
            let mut src =
                File::open(&path).map_err(|e| format!("Failed to open {}: {e}", path.display()))?;
            loop {
                let n = src
                    .read(&mut buf)
                    .map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
                if n == 0 {
                    break;
                }
                zip.write_all(&buf[..n])
                    .map_err(|e| format!("Failed to write zip data: {e}"))?;
            }
        }
    }
    Ok(())
}

fn rotate_backups(dir: &Path, max_backups: usize) {
    if max_backups == 0 {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut zips: Vec<(PathBuf, u64)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            let meta = std::fs::symlink_metadata(&p).ok()?;
            (meta.is_file() && is_valid_backup_filename(&name)).then(|| {
                let m = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map_or(0, |d| d.as_secs());
                (p, m)
            })
        })
        .collect();
    zips.sort_by_key(|a| std::cmp::Reverse(a.1));
    for (old_path, _) in zips.into_iter().skip(max_backups) {
        let _ = std::fs::remove_file(old_path);
    }
}

pub fn delete_backup(root: &Path, backup_dir: &str, name: &str) -> Result<(), String> {
    if !is_valid_backup_filename(name) {
        return Err("Invalid backup filename".to_string());
    }
    let dir = backup_dir_path(root, backup_dir)?;
    let path = dir.join(name);
    let meta =
        std::fs::symlink_metadata(&path).map_err(|_| "Backup file not found".to_string())?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("Backup target is not a regular file".to_string());
    }
    std::fs::remove_file(&path).map_err(|e| format!("Failed to delete backup: {e}"))
}

pub fn schedule_restore(
    root: &Path,
    backup_dir: &str,
    backup_file: &str,
    world_name: &str,
) -> Result<(), String> {
    if !is_valid_backup_filename(backup_file) {
        return Err("Invalid backup filename".to_string());
    }
    let dir = backup_dir_path(root, backup_dir)?;
    let _world_dir = validate_world_and_backup_disjoint(root, &dir, world_name)?;
    let zip_path = dir.join(backup_file);
    let meta =
        std::fs::symlink_metadata(&zip_path).map_err(|_| "Backup file not found".to_string())?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("Backup target is not a regular file".to_string());
    }
    let marker = PendingRestore {
        backup_file: backup_file.to_string(),
        world_name: world_name.to_string(),
    };
    let payload = serde_json::to_vec_pretty(&marker)
        .map_err(|e| format!("Failed to serialize restore marker: {e}"))?;
    crate::files::write_bytes_atomic(&dir.join(RESTORE_MARKER_FILE), &payload)
}

/// Validates a backup zip archive before restore.
///
/// Verifies the archive is a regular non-symlink file, checks every entry path against
/// ZipSlip/traversal/symlink escapes, verifies full stream decompression & CRC32 integrity,
/// and enforces entry-count and uncompressed byte caps.
pub fn validate_backup_archive(zip_path: &Path) -> Result<usize, String> {
    validate_backup_archive_with_limits(
        zip_path,
        MAX_ARCHIVE_ENTRIES,
        MAX_RESTORE_UNCOMPRESSED_BYTES,
    )
}

fn validate_backup_archive_with_limits(
    zip_path: &Path,
    max_entries: usize,
    max_uncompressed_bytes: u64,
) -> Result<usize, String> {
    let meta = std::fs::symlink_metadata(zip_path)
        .map_err(|e| format!("Failed to stat backup archive: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("Backup archive must be a regular file".to_string());
    }

    let file = File::open(zip_path).map_err(|e| format!("Failed to open backup zip: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Invalid backup zip archive: {e}"))?;
    let entry_count = archive.len();
    if entry_count == 0 {
        return Err("Backup archive is empty".to_string());
    }
    if entry_count > max_entries {
        return Err(format!(
            "Backup archive has too many entries ({entry_count} > {max_entries})"
        ));
    }

    let mut total_uncompressed: u64 = 0;
    for i in 0..entry_count {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("Failed to read zip entry {i}: {e}"))?;
        let raw_name = entry
            .name()
            .map_err(|e| format!("Invalid zip entry name at index {i}: {e}"))?;
        if entry.is_symlink() || is_zip_symlink(entry.unix_mode()) {
            return Err(format!(
                "Backup archive contains forbidden symlink entry '{raw_name}'"
            ));
        }
        validate_zip_entry_path(&raw_name, entry.enclosed_name().as_deref())?;

        if !entry.is_dir() {
            let declared = entry.size();
            if total_uncompressed.saturating_add(declared) > max_uncompressed_bytes {
                return Err(format!(
                    "Backup archive exceeds uncompressed size limit ({max_uncompressed_bytes} bytes)"
                ));
            }
            let remaining = max_uncompressed_bytes.saturating_sub(total_uncompressed);
            let mut limited = entry.take(remaining.saturating_add(1));
            let copied = std::io::copy(&mut limited, &mut std::io::sink())
                .map_err(|e| format!("Corrupt backup archive entry {i}: {e}"))?;
            if copied > remaining {
                return Err(format!(
                    "Backup archive exceeds uncompressed size limit ({max_uncompressed_bytes} bytes)"
                ));
            }
            total_uncompressed = total_uncompressed.saturating_add(copied);
        }
    }

    Ok(entry_count)
}

fn ensure_no_symlink_components(base: &Path, rel: &Path) -> Result<(), String> {
    let mut cur = base.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        if let Ok(meta) = std::fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            return Err(format!(
                "Refusing to traverse symlink during restore: {}",
                cur.display()
            ));
        }
    }
    Ok(())
}

fn extract_zip_to_staging(
    zip_path: &Path,
    staging_dir: &Path,
    max_entries: usize,
    max_uncompressed_bytes: u64,
) -> Result<(), String> {
    validate_backup_archive_with_limits(zip_path, max_entries, max_uncompressed_bytes)?;

    let canonical_staging = staging_dir
        .canonicalize()
        .map_err(|e| format!("Failed to resolve restore staging dir: {e}"))?;
    let file = File::open(zip_path).map_err(|e| format!("Failed to open backup zip: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Invalid backup zip archive: {e}"))?;

    let mut total_extracted: u64 = 0;
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("Failed to read zip entry {i}: {e}"))?;
        let raw_name = entry
            .name()
            .map_err(|e| format!("Invalid zip entry name at index {i}: {e}"))?;
        if entry.is_symlink() || is_zip_symlink(entry.unix_mode()) {
            return Err("Backup archive contains forbidden symlink entry".to_string());
        }
        let rel = validate_zip_entry_path(&raw_name, entry.enclosed_name().as_deref())?;
        let out_path = canonical_staging.join(&rel);
        if !out_path.starts_with(&canonical_staging) {
            return Err("Backup archive entry escapes staging directory".to_string());
        }
        ensure_no_symlink_components(&canonical_staging, &rel)?;

        if entry.is_dir() {
            std::fs::create_dir_all(&out_path)
                .map_err(|e| format!("Failed to create dir during restore: {e}"))?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create parent dir during restore: {e}"))?;
            }
            let remaining = max_uncompressed_bytes.saturating_sub(total_extracted);
            let mut limited = entry.take(remaining.saturating_add(1));
            let mut out_file = File::create(&out_path)
                .map_err(|e| format!("Failed to create restored file: {e}"))?;
            let copied = std::io::copy(&mut limited, &mut out_file)
                .map_err(|e| format!("Failed to extract restored file: {e}"))?;
            if copied > remaining {
                return Err("Backup archive exceeds uncompressed size limit".to_string());
            }
            out_file
                .flush()
                .map_err(|e| format!("Failed to flush restored file: {e}"))?;
            total_extracted = total_extracted.saturating_add(copied);
        }
    }
    Ok(())
}

/// Checks for a staged backup restore (`backups/.restore_pending.json`) on server startup
/// BEFORE worlds are opened, safely backing up the previous world folder and extracting the zip.
pub fn apply_pending_restore(root: &Path, backup_dir: &str) -> Result<bool, String> {
    let dir = crate::files::resolve_sandboxed_path(root, backup_dir)?;
    let marker_path = dir.join(RESTORE_MARKER_FILE);
    let Ok(marker_meta) = std::fs::symlink_metadata(&marker_path) else {
        return Ok(false);
    };
    if marker_meta.file_type().is_symlink() || !marker_meta.is_file() {
        return Err("Restore marker is not a regular file".to_string());
    }

    let raw = match std::fs::read(&marker_path) {
        Ok(raw) => raw,
        Err(e) => {
            let _ = std::fs::remove_file(&marker_path);
            return Err(format!("Failed to read restore marker: {e}"));
        }
    };
    let marker: PendingRestore = match serde_json::from_slice(&raw) {
        Ok(marker) => marker,
        Err(e) => {
            let _ = std::fs::remove_file(&marker_path);
            return Err(format!("Invalid restore marker JSON: {e}"));
        }
    };
    if !is_valid_backup_filename(&marker.backup_file) {
        let _ = std::fs::remove_file(&marker_path);
        return Err(format!(
            "Invalid backup filename in restore marker: '{}'",
            marker.backup_file
        ));
    }
    let world_dir = match validate_world_and_backup_disjoint(root, &dir, &marker.world_name) {
        Ok(world_dir) => world_dir,
        Err(err) => {
            let _ = std::fs::remove_file(&marker_path);
            return Err(err);
        }
    };

    let zip_path = dir.join(&marker.backup_file);
    let Ok(zip_meta) = std::fs::symlink_metadata(&zip_path) else {
        let _ = std::fs::remove_file(&marker_path);
        return Err(format!(
            "Pending restore archive '{}' not found",
            marker.backup_file
        ));
    };
    if zip_meta.file_type().is_symlink() || !zip_meta.is_file() {
        let _ = std::fs::remove_file(&marker_path);
        return Err(format!(
            "Pending restore archive '{}' is not a regular file",
            marker.backup_file
        ));
    }

    if let Err(err) = validate_backup_archive(&zip_path) {
        let _ = std::fs::remove_file(&marker_path);
        return Err(err);
    }

    let canonical_root = root
        .canonicalize()
        .map_err(|e| format!("Failed to resolve server root: {e}"))?;
    let staging_dir = match create_unique_staging_dir(&canonical_root, &marker.world_name) {
        Ok(path) => path,
        Err(err) => {
            let _ = std::fs::remove_file(&marker_path);
            return Err(err);
        }
    };
    let mut staging_guard = TempDirGuard::new(staging_dir.clone());

    if let Err(err) = extract_zip_to_staging(
        &zip_path,
        &staging_dir,
        MAX_ARCHIVE_ENTRIES,
        MAX_RESTORE_UNCOMPRESSED_BYTES,
    ) {
        let _ = std::fs::remove_file(&marker_path);
        return Err(err);
    }

    let prev_dir = if std::fs::symlink_metadata(&world_dir).is_ok() {
        let prev = unique_previous_world_path(&canonical_root, &marker.world_name);
        if let Err(e) = std::fs::rename(&world_dir, &prev) {
            let _ = std::fs::remove_file(&marker_path);
            return Err(format!("Failed to preserve previous world: {e}"));
        }
        Some(prev)
    } else {
        None
    };

    if let Err(e) = std::fs::rename(&staging_dir, &world_dir) {
        if let Some(prev) = prev_dir {
            let _ = std::fs::rename(&prev, &world_dir);
        }
        let _ = std::fs::remove_file(&marker_path);
        return Err(format!("Failed to activate restored world: {e}"));
    }
    staging_guard.defuse();
    let _ = std::fs::remove_file(&marker_path);
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_create_rotate_and_restore_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("world");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(world.join("level.dat"), b"original-world").unwrap();

        let created = create_world_backup(dir.path(), "world", "backups", 2).unwrap();
        assert!(created.size > 0);
        assert_eq!(list_backups(dir.path(), "backups").unwrap().len(), 1);

        std::fs::write(world.join("level.dat"), b"modified-world").unwrap();
        schedule_restore(dir.path(), "backups", &created.name, "world").unwrap();
        assert!(apply_pending_restore(dir.path(), "backups").unwrap());
        assert_eq!(
            std::fs::read(world.join("level.dat")).unwrap(),
            b"original-world"
        );
    }

    #[test]
    fn apply_pending_restore_rejects_unsafe_marker_paths() {
        let dir = tempfile::tempdir().unwrap();
        let backups_dir = dir.path().join("backups");
        std::fs::create_dir_all(&backups_dir).unwrap();

        let bad_cases = [
            ("../escape.zip", "world"),
            ("sub/world.zip", "world"),
            ("world.txt", "world"),
            ("world..zip", "world"),
            ("world.zip", "../escape"),
            ("world.zip", "sub/world"),
            ("world.zip", "C:world"),
            ("world.zip", ".."),
            ("world.zip", ""),
            ("world.zip", "backups"),
            ("world.zip", "plugins"),
            ("world.zip", "config"),
            ("world.zip", ".hidden"),
        ];

        for (backup_file, world_name) in bad_cases {
            let marker = serde_json::json!({
                "backup_file": backup_file,
                "world_name": world_name,
            });
            std::fs::write(
                backups_dir.join(RESTORE_MARKER_FILE),
                serde_json::to_vec(&marker).unwrap(),
            )
            .unwrap();
            assert!(
                apply_pending_restore(dir.path(), "backups").is_err(),
                "expected ({backup_file}, {world_name}) to be rejected"
            );
            assert!(
                !backups_dir.join(RESTORE_MARKER_FILE).exists(),
                "invalid marker should be removed on error"
            );
        }
    }

    #[test]
    fn create_world_backup_rejects_unsafe_world_name_and_avoids_collisions() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("world");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(world.join("level.dat"), b"world-data").unwrap();

        for bad_world in [
            "",
            ".",
            "..",
            "../escape",
            "sub/world",
            "C:world",
            "backups",
            "plugins",
        ] {
            assert!(
                create_world_backup(dir.path(), bad_world, "backups", 5).is_err(),
                "expected unsafe world name '{bad_world}' to be rejected"
            );
        }

        let first = create_world_backup(dir.path(), "world", "backups", 5).unwrap();
        let second = create_world_backup(dir.path(), "world", "backups", 5).unwrap();
        assert_ne!(first.name, second.name);
        assert_eq!(list_backups(dir.path(), "backups").unwrap().len(), 2);

        // Ensure no leftover .tmp files exist in backup dir.
        let leftover_tmp: Vec<_> = std::fs::read_dir(dir.path().join("backups"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftover_tmp.is_empty());
    }

    #[test]
    fn apply_pending_restore_cleans_marker_and_staging_on_errors() {
        let dir = tempfile::tempdir().unwrap();
        let backups_dir = dir.path().join("backups");
        std::fs::create_dir_all(&backups_dir).unwrap();
        let marker_path = backups_dir.join(RESTORE_MARKER_FILE);

        // Corrupt JSON marker
        std::fs::write(&marker_path, b"{not valid json").unwrap();
        assert!(apply_pending_restore(dir.path(), "backups").is_err());
        assert!(!marker_path.exists());

        // Corrupt zip file
        std::fs::write(backups_dir.join("broken.zip"), b"not a zip archive").unwrap();
        schedule_restore(dir.path(), "backups", "broken.zip", "world").unwrap();
        assert!(apply_pending_restore(dir.path(), "backups").is_err());
        assert!(!marker_path.exists());
        assert!(!dir.path().join("world.restoring").exists());

        // Zip containing an unsafe path
        let bad_zip = backups_dir.join("traversal.zip");
        let file = File::create(&bad_zip).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("../escape.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"evil").unwrap();
        let finished_file = zip.finish().unwrap();
        drop(finished_file);
        schedule_restore(dir.path(), "backups", "traversal.zip", "world").unwrap();
        assert!(apply_pending_restore(dir.path(), "backups").is_err());
        assert!(!marker_path.exists());
        assert!(!dir.path().join("world.restoring").exists());
    }

    #[test]
    fn create_world_backup_skips_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("world");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(world.join("level.dat"), b"world-data").unwrap();

        let secret = dir.path().join("secret.txt");
        std::fs::write(&secret, b"top-secret").unwrap();

        let link = world.join("linked_secret.txt");
        #[cfg(unix)]
        let link_created = std::os::unix::fs::symlink(&secret, &link).is_ok();
        #[cfg(windows)]
        let link_created = std::os::windows::fs::symlink_file(&secret, &link).is_ok();

        let created = create_world_backup(dir.path(), "world", "backups", 5).unwrap();
        let zip_file = File::open(dir.path().join("backups").join(&created.name)).unwrap();
        let mut archive = zip::ZipArchive::new(zip_file).unwrap();

        assert!(archive.by_name("level.dat").is_ok());
        if link_created {
            assert!(archive.by_name("linked_secret.txt").is_err());
        }
    }

    #[test]
    fn validate_backup_archive_rejects_empty_symlink_backslash_and_corrupt_crc() {
        let dir = tempfile::tempdir().unwrap();

        // Empty zip archive
        let empty_zip = dir.path().join("empty.zip");
        let file = File::create(&empty_zip).unwrap();
        let zip = zip::ZipWriter::new(file);
        drop(zip.finish().unwrap());
        assert!(validate_backup_archive(&empty_zip).is_err());

        // Zip with unix symlink entry
        let symlink_zip = dir.path().join("symlink.zip");
        let file = File::create(&symlink_zip).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.add_symlink("evil_link", "/etc/passwd", SimpleFileOptions::default())
            .unwrap();
        drop(zip.finish().unwrap());
        assert!(validate_backup_archive(&symlink_zip).is_err());

        // Zip with Windows backslash / drive path
        let backslash_zip = dir.path().join("backslash.zip");
        let file = File::create(&backslash_zip).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("sub\\..\\escape.txt", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"evil").unwrap();
        drop(zip.finish().unwrap());
        assert!(validate_backup_archive(&backslash_zip).is_err());

        // Zip with corrupted payload bytes (CRC mismatch)
        let corrupt_zip = dir.path().join("corrupt_crc.zip");
        let file = File::create(&corrupt_zip).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts = SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        zip.start_file("level.dat", opts).unwrap();
        zip.write_all(b"valid-world-bytes-1234567890").unwrap();
        drop(zip.finish().unwrap());
        let mut raw = std::fs::read(&corrupt_zip).unwrap();
        let needle = b"valid-world-bytes";
        let pos = raw
            .windows(needle.len())
            .position(|w| w == needle)
            .unwrap();
        raw[pos] ^= 0xFF;
        std::fs::write(&corrupt_zip, &raw).unwrap();
        assert!(validate_backup_archive(&corrupt_zip).is_err());

        // Zip exceeding uncompressed byte limit
        let big_zip = dir.path().join("limit.zip");
        let file = File::create(&big_zip).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        zip.start_file("data.bin", SimpleFileOptions::default())
            .unwrap();
        zip.write_all(&vec![b'A'; 1024]).unwrap();
        drop(zip.finish().unwrap());
        assert!(validate_backup_archive_with_limits(&big_zip, 10, 512).is_err());
        assert_eq!(
            validate_backup_archive_with_limits(&big_zip, 10, 2048).unwrap(),
            1
        );
    }

    #[test]
    fn apply_pending_restore_preserves_unrelated_directories_and_preexisting_restoring_dir() {
        let dir = tempfile::tempdir().unwrap();
        let world = dir.path().join("world");
        let plugins = dir.path().join("plugins");
        let unrelated_restoring = dir.path().join("world.restoring");
        std::fs::create_dir_all(&world).unwrap();
        std::fs::create_dir_all(&plugins).unwrap();
        std::fs::create_dir_all(&unrelated_restoring).unwrap();
        std::fs::write(world.join("level.dat"), b"v1").unwrap();
        std::fs::write(plugins.join("keep.wasm"), b"plugin-bytes").unwrap();
        std::fs::write(unrelated_restoring.join("important.txt"), b"do-not-delete").unwrap();

        let created = create_world_backup(dir.path(), "world", "backups", 5).unwrap();
        std::fs::write(world.join("level.dat"), b"v2").unwrap();

        // Attempting to schedule restore targeting plugins or backups must fail.
        assert!(schedule_restore(dir.path(), "backups", &created.name, "plugins").is_err());
        assert!(schedule_restore(dir.path(), "backups", &created.name, "backups").is_err());

        // Valid restore must not touch plugins/ or pre-existing world.restoring/.
        schedule_restore(dir.path(), "backups", &created.name, "world").unwrap();
        assert!(apply_pending_restore(dir.path(), "backups").unwrap());
        assert_eq!(std::fs::read(world.join("level.dat")).unwrap(), b"v1");
        assert_eq!(
            std::fs::read(plugins.join("keep.wasm")).unwrap(),
            b"plugin-bytes"
        );
        assert_eq!(
            std::fs::read(unrelated_restoring.join("important.txt")).unwrap(),
            b"do-not-delete"
        );

        // No hidden staging directories left behind.
        let leftover_staging: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".restoring."))
            .collect();
        assert!(leftover_staging.is_empty());
    }

    #[test]
    fn temp_file_guard_cleans_up_on_drop_unless_defused() {
        let dir = tempfile::tempdir().unwrap();
        let orphan = dir.path().join("orphan.tmp");
        std::fs::write(&orphan, b"partial").unwrap();
        {
            let _guard = TempFileGuard::new(orphan.clone());
        }
        assert!(!orphan.exists());

        let kept = dir.path().join("kept.tmp");
        std::fs::write(&kept, b"complete").unwrap();
        let mut guard = TempFileGuard::new(kept.clone());
        guard.defuse();
        drop(guard);
        assert!(kept.exists());
    }
}
