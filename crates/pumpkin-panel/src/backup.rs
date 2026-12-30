use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use time::OffsetDateTime;
use zip::write::SimpleFileOptions;

const RESTORE_MARKER_FILE: &str = ".restore_pending.json";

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

fn is_safe_single_segment(name: &str) -> bool {
    if name.is_empty()
        || name == "."
        || name.contains("..")
        || name.contains(['/', '\\', '\0', ':'])
    {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!(components.next(), Some(std::path::Component::Normal(_)))
        && components.next().is_none()
}

fn is_valid_backup_filename(name: &str) -> bool {
    is_safe_single_segment(name)
        && Path::new(name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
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
        if !path.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !Path::new(&name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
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

pub fn create_world_backup(
    root: &Path,
    world_name: &str,
    backup_dir: &str,
    max_backups: usize,
) -> Result<BackupEntry, String> {
    if !is_safe_single_segment(world_name) {
        return Err("Invalid world name".to_string());
    }
    let world_dir = root.join(world_name);
    if !world_dir.is_dir() {
        return Err(format!(
            "World directory '{}' not found",
            world_dir.display()
        ));
    }
    let dir = backup_dir_path(root, backup_dir)?;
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
    let mut file_name = format!("{base_name}.zip");
    let mut zip_path = dir.join(&file_name);
    let mut suffix: u32 = 1;
    while zip_path.exists() {
        file_name = format!("{base_name}-{suffix}.zip");
        zip_path = dir.join(&file_name);
        suffix = suffix.saturating_add(1);
    }
    let tmp_path = dir.join(format!("{file_name}.tmp"));

    let file = File::create(&tmp_path).map_err(|e| format!("Failed to create backup file: {e}"))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    add_dir_recursive(&world_dir, &world_dir, &mut zip, options)?;
    zip.finish()
        .map_err(|e| format!("Failed to finalize backup archive: {e}"))?;

    std::fs::rename(&tmp_path, &zip_path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!("Failed to move backup archive into place: {e}")
    })?;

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

fn add_dir_recursive(
    base: &Path,
    current: &Path,
    zip: &mut zip::ZipWriter<File>,
    options: SimpleFileOptions,
) -> Result<(), String> {
    let rd = std::fs::read_dir(current).map_err(|e| format!("Failed to read world dir: {e}"))?;
    let mut buf = vec![0u8; 64 * 1024].into_boxed_slice();
    for entry in rd.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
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
            let _ = zip.add_directory(format!("{rel_str}/"), options);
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
            (p.is_file()
                && p.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("zip")))
            .then(|| {
                let m = e
                    .metadata()
                    .ok()
                    .and_then(|m| m.modified().ok())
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
    if !path.is_file() {
        return Err("Backup file not found".to_string());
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
    if !is_safe_single_segment(world_name) {
        return Err("Invalid world name".to_string());
    }
    let dir = backup_dir_path(root, backup_dir)?;
    if !dir.join(backup_file).is_file() {
        return Err("Backup file not found".to_string());
    }
    let marker = PendingRestore {
        backup_file: backup_file.to_string(),
        world_name: world_name.to_string(),
    };
    let payload = serde_json::to_vec_pretty(&marker)
        .map_err(|e| format!("Failed to serialize restore marker: {e}"))?;
    crate::files::write_bytes_atomic(&dir.join(RESTORE_MARKER_FILE), &payload)
}

fn extract_zip_to_staging(zip_path: &Path, staging_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("Failed to open backup zip: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Invalid backup zip archive: {e}"))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Failed to read zip entry {i}: {e}"))?;
        let Some(enclosed) = entry.enclosed_name() else {
            return Err("Backup archive contains unsafe path".to_string());
        };
        let out_path = staging_dir.join(enclosed);
        if entry.is_dir() {
            std::fs::create_dir_all(&out_path)
                .map_err(|e| format!("Failed to create dir during restore: {e}"))?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("Failed to create parent dir during restore: {e}"))?;
            }
            let mut out_file = File::create(&out_path)
                .map_err(|e| format!("Failed to create restored file: {e}"))?;
            std::io::copy(&mut entry, &mut out_file)
                .map_err(|e| format!("Failed to extract restored file: {e}"))?;
        }
    }
    Ok(())
}

/// Checks for a staged backup restore (`backups/.restore_pending.json`) on server startup
/// BEFORE worlds are opened, safely backing up the previous world folder and extracting the zip.
pub fn apply_pending_restore(root: &Path, backup_dir: &str) -> Result<bool, String> {
    let dir = root.join(backup_dir);
    let marker_path = dir.join(RESTORE_MARKER_FILE);
    if !marker_path.is_file() {
        return Ok(false);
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
    if !is_safe_single_segment(&marker.world_name) {
        let _ = std::fs::remove_file(&marker_path);
        return Err(format!(
            "Invalid world name in restore marker: '{}'",
            marker.world_name
        ));
    }
    let zip_path = dir.join(&marker.backup_file);
    if !zip_path.is_file() {
        let _ = std::fs::remove_file(&marker_path);
        return Err(format!(
            "Pending restore archive '{}' not found",
            marker.backup_file
        ));
    }

    let world_dir = root.join(&marker.world_name);
    let staging_dir = root.join(format!("{}.restoring", marker.world_name));
    if staging_dir.exists() {
        let _ = std::fs::remove_dir_all(&staging_dir);
    }
    if let Err(e) = std::fs::create_dir_all(&staging_dir) {
        let _ = std::fs::remove_file(&marker_path);
        return Err(format!("Failed to create restore staging dir: {e}"));
    }

    if let Err(err) = extract_zip_to_staging(&zip_path, &staging_dir) {
        let _ = std::fs::remove_dir_all(&staging_dir);
        let _ = std::fs::remove_file(&marker_path);
        return Err(err);
    }

    let prev_dir = if world_dir.exists() {
        let now = OffsetDateTime::now_utc().unix_timestamp();
        let prev = root.join(format!("{}.before_restore-{now}", marker.world_name));
        if let Err(e) = std::fs::rename(&world_dir, &prev) {
            let _ = std::fs::remove_dir_all(&staging_dir);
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
        let _ = std::fs::remove_dir_all(&staging_dir);
        let _ = std::fs::remove_file(&marker_path);
        return Err(format!("Failed to activate restored world: {e}"));
    }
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

        for bad_world in ["", ".", "..", "../escape", "sub/world", "C:world"] {
            assert!(
                create_world_backup(dir.path(), bad_world, "backups", 5).is_err(),
                "expected unsafe world name '{bad_world}' to be rejected"
            );
        }

        let first = create_world_backup(dir.path(), "world", "backups", 5).unwrap();
        let second = create_world_backup(dir.path(), "world", "backups", 5).unwrap();
        assert_ne!(first.name, second.name);
        assert_eq!(list_backups(dir.path(), "backups").unwrap().len(), 2);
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
}
