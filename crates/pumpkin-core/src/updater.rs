//! Self-update downloader, SHA-256 verifier, staging manager, and restart-time applier.
//!
//! Safety guarantees:
//! - Downloads into a temporary file next to the current executable, never touching `world/`
//!   or `pumpkin.toml`.
//! - Verifies `checksums.sha256` strictly; on mismatch, deletes the downloaded file immediately
//!   and refuses to stage or replace the running executable.
//! - On Windows (where a running `.exe` cannot be overwritten in place) and Unix alike,
//!   renames the active executable to `<exe>.bak` before moving the verified `.staged` binary
//!   into place, rolling back automatically if the swap fails.

use std::{
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use pumpkin_config::UpdaterConfig;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;
use tokio::sync::Mutex as AsyncMutex;

use crate::update_checker::{GitHubRelease, check_for_updates_from_url};

const CARGO_PKG_VERSION: &str = env!("CARGO_PKG_VERSION");

static STAGING_LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();
static TEMP_NONCE: AtomicU64 = AtomicU64::new(1);

fn staging_lock() -> &'static AsyncMutex<()> {
    STAGING_LOCK.get_or_init(|| AsyncMutex::new(()))
}

/// Metadata written alongside a verified staged update binary.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StagedUpdateMeta {
    pub target_version: String,
    pub asset_name: String,
    pub sha256: String,
}

/// Summary returned after a staged update is applied to the executable path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedUpdate {
    pub version: String,
    pub backup_path: PathBuf,
    pub executable_path: PathBuf,
}

/// Result of staging a downloaded release binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagedUpdate {
    pub version: String,
    pub asset_name: String,
    pub sha256: String,
    pub staged_path: PathBuf,
}

/// Errors produced by the self-updater.
#[derive(Debug, Error)]
pub enum UpdaterError {
    #[error("No prebuilt release asset is available for this platform ({os}/{arch})")]
    UnsupportedPlatform { os: &'static str, arch: &'static str },

    #[error("HTTP request failed: {0}")]
    Http(#[from] reqwest::Error),

    #[error("Filesystem error: {0}")]
    Io(#[from] io::Error),

    #[error("Checksum entry for '{asset_name}' was not found in checksums.sha256")]
    MissingChecksum { asset_name: String },

    #[error("SHA-256 verification failed (expected {expected}, got {actual}); discarded download")]
    ChecksumMismatch { expected: String, actual: String },

    #[error("Invalid staged update metadata: {0}")]
    InvalidMetadata(String),

    #[error("Current executable path has no parent directory: {}", .0.display())]
    InvalidExecutablePath(PathBuf),

    #[error("Already running the latest version ({current})")]
    AlreadyUpToDate { current: String },
}

/// Returns the release asset filename matching the current OS and CPU architecture.
#[must_use]
#[allow(clippy::missing_const_for_fn)]
pub fn platform_asset_name() -> Option<&'static str> {
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    {
        Some("pumpkin-X64-Windows.exe")
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        if std::arch::is_x86_feature_detected!("avx2")
            && std::arch::is_x86_feature_detected!("bmi1")
            && std::arch::is_x86_feature_detected!("bmi2")
            && std::arch::is_x86_feature_detected!("fma")
            && std::arch::is_x86_feature_detected!("movbe")
        {
            Some("pumpkin-X64-v3-Linux")
        } else {
            Some("pumpkin-X64-Linux")
        }
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        Some("pumpkin-ARM64-Linux")
    }

    #[cfg(not(any(
        all(target_os = "windows", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "linux", target_arch = "aarch64"),
    )))]
    {
        None
    }
}

/// Parses a `checksums.sha256` file and returns the expected lowercase 64-char hex digest
/// for `asset_name`, if present and well-formed.
#[must_use]
pub fn parse_checksums_sha256(content: &str, asset_name: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(hash) = parts.next() else {
            continue;
        };
        let Some(raw_file) = parts.next() else {
            continue;
        };
        let file_name = raw_file
            .trim_start_matches('*')
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(raw_file);
        if file_name == asset_name
            && hash.len() == 64
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

/// Computes the lowercase hex SHA-256 digest of a file on disk.
pub fn compute_file_sha256(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024].into_boxed_slice();
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Verifies that `path` matches `expected_hex` (case-insensitive).
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<String, UpdaterError> {
    let actual = compute_file_sha256(path)?;
    let expected = expected_hex.trim().to_ascii_lowercase();
    if actual != expected {
        return Err(UpdaterError::ChecksumMismatch { expected, actual });
    }
    Ok(actual)
}

/// Returns the path where a staged update binary is stored next to `current_exe`.
#[must_use]
pub fn staged_binary_path(current_exe: &Path) -> PathBuf {
    let mut os = current_exe.as_os_str().to_os_string();
    os.push(".staged");
    PathBuf::from(os)
}

/// Returns a unique temporary download path used before checksum verification succeeds.
#[must_use]
pub fn unique_temp_download_path(current_exe: &Path) -> PathBuf {
    let pid = std::process::id();
    let seq = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let mut os = current_exe.as_os_str().to_os_string();
    os.push(format!(".downloading.{pid}.{seq}"));
    PathBuf::from(os)
}

/// Returns the default temporary download path prefix used before checksum verification succeeds.
#[must_use]
pub fn temp_download_path(current_exe: &Path) -> PathBuf {
    let mut os = current_exe.as_os_str().to_os_string();
    os.push(".downloading");
    PathBuf::from(os)
}

/// Returns the path where staged update metadata is stored next to `current_exe`.
#[must_use]
pub fn staged_meta_path(current_exe: &Path) -> PathBuf {
    let mut os = current_exe.as_os_str().to_os_string();
    os.push(".staged.json");
    PathBuf::from(os)
}

/// Returns the backup path where the previous executable is preserved on update.
#[must_use]
pub fn backup_binary_path(current_exe: &Path) -> PathBuf {
    let mut os = current_exe.as_os_str().to_os_string();
    os.push(".bak");
    PathBuf::from(os)
}

/// Returns `true` if both the staged binary and its metadata file exist for `current_exe`.
#[must_use]
pub fn has_staged_update(current_exe: &Path) -> bool {
    staged_binary_path(current_exe).is_file() && staged_meta_path(current_exe).is_file()
}

/// Queries the configured GitHub repository for a release newer than `current_version`.
///
/// If direct access to `api.github.com` fails and a mirror is configured under `[updater]`,
/// retries the query through the configured mirror.
pub async fn check_latest_release(
    config: &UpdaterConfig,
    current_version: &str,
) -> Result<Option<GitHubRelease>, UpdaterError> {
    let url = config.latest_release_api_url();
    match check_for_updates_from_url(
        &url,
        current_version,
        config.connect_timeout_ms,
        config.read_timeout_ms,
    )
    .await
    {
        Ok(release) => Ok(release),
        Err(direct_err) => {
            if let Some(mirrored_url) = config.mirrored_url(&url)
                && let Ok(release) = check_for_updates_from_url(
                    &mirrored_url,
                    current_version,
                    config.connect_timeout_ms,
                    config.read_timeout_ms,
                )
                .await
            {
                return Ok(release);
            }
            Err(UpdaterError::Http(direct_err))
        }
    }
}

/// Downloads, verifies against `checksums.sha256`, and stages an update for `current_exe`
/// using explicit asset and checksum URLs.
pub async fn stage_update_from_urls(
    current_exe: &Path,
    target_version: &str,
    asset_name: &str,
    binary_url: &str,
    checksums_url: &str,
    connect_timeout_ms: u32,
    download_timeout_secs: u64,
) -> Result<StagedUpdate, UpdaterError> {
    if current_exe.parent().is_none() {
        return Err(UpdaterError::InvalidExecutablePath(
            current_exe.to_path_buf(),
        ));
    }

    let _guard = staging_lock().lock().await;

    let user_agent = format!("PumpkinPreserve/{CARGO_PKG_VERSION}");
    let client = pumpkin_auth::client_builder()
        .connect_timeout(Duration::from_millis(u64::from(connect_timeout_ms)))
        .timeout(Duration::from_secs(download_timeout_secs.max(10)))
        .user_agent(&user_agent)
        .build()?;

    let checksums_text = client
        .get(checksums_url)
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?;

    let expected_sha256 =
        parse_checksums_sha256(&checksums_text, asset_name).ok_or_else(|| {
            UpdaterError::MissingChecksum {
                asset_name: asset_name.to_string(),
            }
        })?;

    let tmp_path = unique_temp_download_path(current_exe);
    let _ = fs::remove_file(&tmp_path);

    let download_result: Result<(), UpdaterError> = async {
        let mut response = client
            .get(binary_url)
            .send()
            .await?
            .error_for_status()?;
        let mut out = File::create(&tmp_path)?;
        while let Some(chunk) = response.chunk().await? {
            out.write_all(&chunk)?;
        }
        out.sync_all()?;
        Ok(())
    }
    .await;

    if let Err(err) = download_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = verify_file_sha256(&tmp_path, &expected_sha256) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o755);
        let _ = fs::set_permissions(&tmp_path, perms);
    }

    let staged_path = staged_binary_path(current_exe);
    let _ = fs::remove_file(&staged_path);
    if let Err(err) = fs::rename(&tmp_path, &staged_path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(UpdaterError::Io(err));
    }

    let meta = StagedUpdateMeta {
        target_version: target_version.to_string(),
        asset_name: asset_name.to_string(),
        sha256: expected_sha256.clone(),
    };
    let meta_json = serde_json::to_string_pretty(&meta)
        .map_err(|err| UpdaterError::InvalidMetadata(err.to_string()))?;
    fs::write(staged_meta_path(current_exe), meta_json)?;

    Ok(StagedUpdate {
        version: target_version.to_string(),
        asset_name: asset_name.to_string(),
        sha256: expected_sha256,
        staged_path,
    })
}

/// Downloads, verifies, and stages the specified `version` (or `"latest"`) from `config`.
///
/// When `version` is `None` (or `"latest"`), verifies that a newer release exists compared to
/// `CARGO_PKG_VERSION` and returns [`UpdaterError::AlreadyUpToDate`] if the server is already
/// up to date (or newer than the published release).
pub async fn stage_release_update(
    current_exe: &Path,
    config: &UpdaterConfig,
    version: Option<&str>,
) -> Result<StagedUpdate, UpdaterError> {
    let asset_name = platform_asset_name().ok_or(UpdaterError::UnsupportedPlatform {
        os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
    })?;

    let target_tag = match version
        .map(str::trim)
        .filter(|v| !v.is_empty() && *v != "latest")
    {
        Some(tag) => tag.to_string(),
        None => match check_latest_release(config, CARGO_PKG_VERSION).await? {
            Some(release) => release.tag_name,
            None => {
                return Err(UpdaterError::AlreadyUpToDate {
                    current: CARGO_PKG_VERSION.to_string(),
                });
            }
        },
    };

    let tag_arg = (target_tag != "latest").then_some(target_tag.as_str());
    let binary_url = config.release_asset_url(tag_arg, asset_name);
    let checksums_url = config.release_asset_url(tag_arg, "checksums.sha256");

    stage_update_from_urls(
        current_exe,
        &target_tag,
        asset_name,
        &binary_url,
        &checksums_url,
        config.connect_timeout_ms,
        180,
    )
    .await
}

fn choose_backup_path(current_exe: &Path) -> PathBuf {
    let default_backup = backup_binary_path(current_exe);
    if !default_backup.exists() || fs::remove_file(&default_backup).is_ok() {
        return default_backup;
    }
    let pid = std::process::id();
    let seq = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
    let mut os = default_backup.into_os_string();
    os.push(format!(".{pid}.{seq}"));
    PathBuf::from(os)
}

/// Applies a previously staged update to `current_exe`, preserving the old executable at
/// `<current_exe>.bak`.
///
/// Returns `Ok(None)` when no staged update is present. If the staged binary fails
/// re-verification, cleans up the staged files and returns [`UpdaterError::ChecksumMismatch`]
/// without modifying `current_exe`.
pub fn apply_staged_update(current_exe: &Path) -> Result<Option<AppliedUpdate>, UpdaterError> {
    let staged_path = staged_binary_path(current_exe);
    let meta_path = staged_meta_path(current_exe);

    if !staged_path.is_file() || !meta_path.is_file() {
        return Ok(None);
    }

    let raw_meta = fs::read_to_string(&meta_path)?;
    let meta: StagedUpdateMeta = serde_json::from_str(&raw_meta)
        .map_err(|err| UpdaterError::InvalidMetadata(err.to_string()))?;

    if let Err(err) = verify_file_sha256(&staged_path, &meta.sha256) {
        let _ = fs::remove_file(&staged_path);
        let _ = fs::remove_file(&meta_path);
        return Err(err);
    }

    let backup_path = choose_backup_path(current_exe);

    // Rename active executable to `.bak` (supported even for a running `.exe` on Windows).
    if current_exe.exists() {
        fs::rename(current_exe, &backup_path)?;
    }

    if let Err(err) = fs::rename(&staged_path, current_exe) {
        // Attempt rollback so the user is never left without an executable.
        if backup_path.exists() {
            let _ = fs::rename(&backup_path, current_exe);
        }
        return Err(UpdaterError::Io(err));
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o755);
        let _ = fs::set_permissions(current_exe, perms);
    }

    let _ = fs::remove_file(&meta_path);

    Ok(Some(AppliedUpdate {
        version: meta.target_version,
        backup_path,
        executable_path: current_exe.to_path_buf(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update_checker::{check_for_updates_from_url, is_newer_version};
    use axum::{Router, http::StatusCode, response::IntoResponse, routing::get};

    fn sha256_hex(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    async fn spawn_router(app: Router) -> String {
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    #[test]
    fn is_newer_version_edge_cases() {
        // Basic core & prefix handling
        assert!(is_newer_version("0.1.0", "0.2.0"));
        assert!(is_newer_version("0.2.0", "v0.2.1"));
        assert!(is_newer_version("v0.2.0", "V1.0.0"));
        assert!(is_newer_version("  v0.3.1  ", "  0.3.2  "));

        // Short tags (`0.3` / `0.4` / `1`) vs full PumpkinPreserve versions
        assert!(is_newer_version("0.3", "0.4"));
        assert!(is_newer_version("0.3", "v0.4"));
        assert!(is_newer_version("0.3", "0.3.1"));
        assert!(is_newer_version("0.3", "0.3.1+26.4.1-26.70"));
        assert!(is_newer_version("0.3.1+26.4.1-26.70", "0.4"));
        assert!(is_newer_version("0.3.1+26.4.1-26.70", "v0.4"));
        assert!(is_newer_version("1", "2"));
        assert!(!is_newer_version("0.3.1+26.4.1-26.70", "0.3"));
        assert!(!is_newer_version("0.4", "0.3"));
        assert!(!is_newer_version("0.3", "0.3.0"));
        assert!(!is_newer_version("0.3.0", "0.3"));

        // Full PumpkinPreserve version with MC version + protocol/build metadata
        assert!(is_newer_version(
            "0.3.1+26.4.1-26.70",
            "0.3.1+26.4.1-26.71"
        ));
        assert!(is_newer_version(
            "0.3.1+26.4.1-26.70",
            "0.3.1+26.4.1-26.100"
        ));
        assert!(is_newer_version(
            "0.3.1+26.4-26.70",
            "0.3.1+26.4.1-26.70"
        ));
        assert!(is_newer_version(
            "0.3.1+26.3-26.60",
            "0.3.1+26.4.1-26.70"
        ));
        assert!(is_newer_version(
            "0.3.1+26.4.1-26.70",
            "0.3.2+26.4.1-26.70"
        ));
        assert!(!is_newer_version(
            "0.3.1+26.4.1-26.70",
            "0.3.1+26.4.1-26.70"
        ));
        assert!(!is_newer_version(
            "0.3.1+26.4.1-26.70",
            "v0.3.1+26.4.1-26.70"
        ));
        assert!(!is_newer_version(
            "0.3.1+26.4.1-26.70",
            "0.3.1+26.4-26.70"
        ));
        assert!(!is_newer_version(
            "0.3.1+26.4.1-26.70",
            "0.3.1+26.4.1-26.69"
        ));
        assert!(!is_newer_version("0.3.1+26.4.1-26.70", "0.3.1"));
        assert!(!is_newer_version("0.3.1", "0.3.1+26.4.1-26.70"));

        // Pre-release ordering (SemVer 2.0.0)
        assert!(is_newer_version("1.0.0-alpha", "1.0.0-alpha.1"));
        assert!(is_newer_version("1.0.0-alpha.1", "1.0.0-alpha.2"));
        assert!(is_newer_version("1.0.0-alpha.2", "1.0.0-alpha.10"));
        assert!(is_newer_version("1.0.0-alpha.10", "1.0.0-alpha.beta"));
        assert!(is_newer_version("1.0.0-1", "1.0.0-alpha"));
        assert!(is_newer_version("1.0.0-alpha.2", "1.0.0-beta.1"));
        assert!(is_newer_version("1.0.0-rc.1", "1.0.0"));
        assert!(is_newer_version(
            "0.3.1-rc.1+26.4.1-26.70",
            "0.3.1+26.4.1-26.70"
        ));
        assert!(!is_newer_version("1.0.0", "1.0.0-rc.1"));
        assert!(!is_newer_version("1.0.0-alpha.beta", "1.0.0-alpha.10"));
        assert!(!is_newer_version("1.0.0-alpha", "1.0.0-1"));
        assert!(!is_newer_version("1.0.0-rc.1", "1.0.0-rc.1"));

        // Legacy build metadata regression checks
        assert!(is_newer_version("0.2.1+26.3-26.51", "0.2.1+26.3-26.60"));
        assert!(!is_newer_version("0.2.1+26.3-26.60", "0.2.1+26.3-26.51"));

        // Equal, older, and malformed versions
        assert!(!is_newer_version("1.2.3", "1.2.3"));
        assert!(!is_newer_version("1.2.3", "1.2.2"));
        assert!(!is_newer_version("2.0.0", "1.9.9"));
        assert!(!is_newer_version("1.0.0", "nightly"));
        assert!(!is_newer_version("invalid", "1.0.0"));
        assert!(!is_newer_version("1.0.0", "1.2.3.4"));
        assert!(!is_newer_version("0.3.1", "0.3.2-"));
        assert!(!is_newer_version("0.3.1", "0.3.2+"));
        assert!(!is_newer_version("0.3.0-", "0.3.0"));
        assert!(!is_newer_version("0.3.0+", "0.3.1"));
        assert!(!is_newer_version("0..3", "0.4"));
        assert!(!is_newer_version("v", "0.4"));
        assert!(!is_newer_version("", ""));
        assert!(!is_newer_version("   ", "0.3.1"));
    }

    #[test]
    fn parse_checksums_sha256_edge_cases() {
        let hash_a = "a".repeat(64);
        let hash_b = "B".repeat(64);
        let hash_c = "0123456789abcdef".repeat(4);
        let short_hash = "deadbeef";
        let non_hex_hash = "g".repeat(64);

        let manifest = format!(
            "\
# Release checksums
{hash_a}  pumpkin-X64-Linux
{hash_b} *dist/pumpkin-X64-Windows.exe
{hash_c}  release\\arm64\\pumpkin-ARM64-Linux
{short_hash}  too-short.bin
{non_hex_hash}  non-hex.bin
malformed_single_token
"
        );

        assert_eq!(
            parse_checksums_sha256(&manifest, "pumpkin-X64-Linux"),
            Some(hash_a)
        );
        assert_eq!(
            parse_checksums_sha256(&manifest, "pumpkin-X64-Windows.exe"),
            Some("b".repeat(64))
        );
        assert_eq!(
            parse_checksums_sha256(&manifest, "pumpkin-ARM64-Linux"),
            Some(hash_c)
        );
        assert_eq!(parse_checksums_sha256(&manifest, "too-short.bin"), None);
        assert_eq!(parse_checksums_sha256(&manifest, "non-hex.bin"), None);
        assert_eq!(parse_checksums_sha256(&manifest, "missing.bin"), None);
    }

    #[tokio::test]
    async fn stage_update_rejects_checksum_mismatch_and_cleans_up() {
        let dir = tempfile::tempdir().unwrap();
        let active_exe = dir.path().join("pumpkin.exe");
        fs::write(&active_exe, b"original-binary-v1").unwrap();

        let bad_payload: &'static [u8] = b"corrupted-payload-bytes";
        let expected_hash = sha256_hex(b"expected-genuine-payload");
        let checksums_body = format!("{expected_hash}  pumpkin-X64-Windows.exe\n");

        let app = Router::new()
            .route(
                "/checksums.sha256",
                get(move || {
                    let body = checksums_body.clone();
                    async move { (StatusCode::OK, body) }
                }),
            )
            .route(
                "/pumpkin-X64-Windows.exe",
                get(move || async move { (StatusCode::OK, bad_payload) }),
            );

        let base = spawn_router(app).await;
        let err = stage_update_from_urls(
            &active_exe,
            "v2.0.0",
            "pumpkin-X64-Windows.exe",
            &format!("{base}/pumpkin-X64-Windows.exe"),
            &format!("{base}/checksums.sha256"),
            5_000,
            15,
        )
        .await
        .expect_err("mismatched checksum must fail");

        assert!(
            matches!(err, UpdaterError::ChecksumMismatch { .. }),
            "expected ChecksumMismatch, got {err:?}"
        );
        let leftover_downloads: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".downloading"))
            .collect();
        assert!(
            leftover_downloads.is_empty(),
            ".downloading file must be deleted on mismatch"
        );
        assert!(
            !staged_binary_path(&active_exe).exists(),
            ".staged file must not be created on mismatch"
        );
        assert!(
            !staged_meta_path(&active_exe).exists(),
            ".staged.json must not be created on mismatch"
        );
        assert_eq!(fs::read(&active_exe).unwrap(), b"original-binary-v1");
    }

    #[tokio::test]
    async fn check_for_updates_handles_rate_limit_403_and_timeout_cleanly() {
        let app = Router::new()
            .route(
                "/rate-limited",
                get(|| async {
                    (StatusCode::FORBIDDEN, "API rate limit exceeded").into_response()
                }),
            )
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    (StatusCode::OK, "{}")
                }),
            );

        let base = spawn_router(app).await;

        let rate_err =
            check_for_updates_from_url(&format!("{base}/rate-limited"), "0.1.0", 2_000, 2_000)
                .await
                .expect_err("HTTP 403 must return Err");
        assert_eq!(rate_err.status(), Some(reqwest::StatusCode::FORBIDDEN));

        let timeout_err =
            check_for_updates_from_url(&format!("{base}/slow"), "0.1.0", 1_000, 150)
                .await
                .expect_err("slow endpoint must time out cleanly");
        assert!(
            timeout_err.is_timeout(),
            "expected timeout error, got {timeout_err:?}"
        );
    }

    #[tokio::test]
    async fn full_update_cycle_replaces_binary_and_preserves_world_and_config() {
        let dir = tempfile::tempdir().unwrap();
        let active_exe = dir.path().join("pumpkin.exe");
        let world_dir = dir.path().join("world");
        let level_dat = world_dir.join("level.dat");
        let config_toml = dir.path().join("pumpkin.toml");

        fs::create_dir_all(&world_dir).unwrap();
        fs::write(&active_exe, b"pumpkin-v1-binary").unwrap();
        fs::write(&level_dat, b"precious-world-level-dat").unwrap();
        fs::write(&config_toml, "default_level_name = \"world\"\n").unwrap();

        let new_payload: &'static [u8] = b"pumpkin-v2-verified-binary";
        let expected_hash = sha256_hex(new_payload);
        let checksums_body = format!("{expected_hash} *pumpkin-X64-Windows.exe\n");

        let app = Router::new()
            .route(
                "/checksums.sha256",
                get(move || {
                    let body = checksums_body.clone();
                    async move { (StatusCode::OK, body) }
                }),
            )
            .route(
                "/pumpkin-X64-Windows.exe",
                get(move || async move { (StatusCode::OK, new_payload) }),
            );

        let base = spawn_router(app).await;
        let staged = stage_update_from_urls(
            &active_exe,
            "v2.0.0",
            "pumpkin-X64-Windows.exe",
            &format!("{base}/pumpkin-X64-Windows.exe"),
            &format!("{base}/checksums.sha256"),
            5_000,
            15,
        )
        .await
        .expect("staging valid release must succeed");

        assert_eq!(staged.version, "v2.0.0");
        assert_eq!(staged.sha256, expected_hash);
        assert!(has_staged_update(&active_exe));
        assert_eq!(fs::read(&active_exe).unwrap(), b"pumpkin-v1-binary");

        let applied = apply_staged_update(&active_exe)
            .expect("applying valid staged update must succeed")
            .expect("staged update should be present");

        assert_eq!(applied.version, "v2.0.0");
        assert_eq!(applied.executable_path, active_exe);
        assert_eq!(applied.backup_path, backup_binary_path(&active_exe));

        assert_eq!(fs::read(&active_exe).unwrap(), new_payload);
        assert_eq!(fs::read(&applied.backup_path).unwrap(), b"pumpkin-v1-binary");
        assert!(!staged_meta_path(&active_exe).exists());
        assert!(!staged_binary_path(&active_exe).exists());
        assert!(!has_staged_update(&active_exe));

        assert_eq!(fs::read(&level_dat).unwrap(), b"precious-world-level-dat");
        assert_eq!(
            fs::read_to_string(&config_toml).unwrap(),
            "default_level_name = \"world\"\n"
        );
    }

    #[test]
    fn apply_staged_update_detects_tampered_staged_binary_and_deletes_it() {
        let dir = tempfile::tempdir().unwrap();
        let active_exe = dir.path().join("pumpkin.exe");
        fs::write(&active_exe, b"original-safe-binary").unwrap();

        let staged_path = staged_binary_path(&active_exe);
        let meta_path = staged_meta_path(&active_exe);
        fs::write(&staged_path, b"tampered-malicious-bytes").unwrap();
        let meta = StagedUpdateMeta {
            target_version: "v2.0.0".to_string(),
            asset_name: "pumpkin-X64-Windows.exe".to_string(),
            sha256: sha256_hex(b"genuine-v2-bytes"),
        };
        fs::write(&meta_path, serde_json::to_string(&meta).unwrap()).unwrap();

        let err = apply_staged_update(&active_exe)
            .expect_err("tampered staged binary must be rejected");
        assert!(matches!(err, UpdaterError::ChecksumMismatch { .. }));
        assert!(
            !staged_path.exists(),
            "tampered .staged file must be deleted"
        );
        assert!(
            !meta_path.exists(),
            "tampered .staged.json file must be deleted"
        );
        assert!(
            !backup_binary_path(&active_exe).exists(),
            "backup must not be created when verification fails"
        );
        assert_eq!(fs::read(&active_exe).unwrap(), b"original-safe-binary");
    }

    #[tokio::test]
    async fn concurrent_stage_update_calls_serialize_without_corrupting_temp_files() {
        let dir = tempfile::tempdir().unwrap();
        let active_exe = dir.path().join("pumpkin.exe");
        fs::write(&active_exe, b"original-v1").unwrap();

        let payload: &'static [u8] = b"verified-v2-payload-bytes";
        let expected_hash = sha256_hex(payload);
        let checksums_body = format!("{expected_hash}  pumpkin-X64-Windows.exe\n");

        let app = Router::new()
            .route(
                "/checksums.sha256",
                get(move || {
                    let body = checksums_body.clone();
                    async move { (StatusCode::OK, body) }
                }),
            )
            .route(
                "/pumpkin-X64-Windows.exe",
                get(move || async move { (StatusCode::OK, payload) }),
            );

        let base = spawn_router(app).await;
        let bin_url = format!("{base}/pumpkin-X64-Windows.exe");
        let sum_url = format!("{base}/checksums.sha256");

        let (r1, r2) = tokio::join!(
            stage_update_from_urls(
                &active_exe,
                "v2.0.0",
                "pumpkin-X64-Windows.exe",
                &bin_url,
                &sum_url,
                5_000,
                15,
            ),
            stage_update_from_urls(
                &active_exe,
                "v2.0.0",
                "pumpkin-X64-Windows.exe",
                &bin_url,
                &sum_url,
                5_000,
                15,
            ),
        );

        assert!(r1.is_ok(), "first concurrent stage failed: {r1:?}");
        assert!(r2.is_ok(), "second concurrent stage failed: {r2:?}");
        assert!(has_staged_update(&active_exe));
        let leftover: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".downloading"))
            .collect();
        assert!(leftover.is_empty());
    }

    #[test]
    fn apply_staged_update_falls_back_when_default_backup_path_is_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let active_exe = dir.path().join("pumpkin.exe");
        fs::write(&active_exe, b"old-binary").unwrap();

        let blocked_bak = backup_binary_path(&active_exe);
        fs::create_dir_all(&blocked_bak).unwrap();
        fs::write(blocked_bak.join("lock"), b"busy").unwrap();

        let new_bytes = b"new-binary-v2";
        fs::write(staged_binary_path(&active_exe), new_bytes).unwrap();
        let meta = StagedUpdateMeta {
            target_version: "v2.0.0".to_string(),
            asset_name: "pumpkin-X64-Windows.exe".to_string(),
            sha256: sha256_hex(new_bytes),
        };
        fs::write(
            staged_meta_path(&active_exe),
            serde_json::to_string(&meta).unwrap(),
        )
        .unwrap();

        let applied = apply_staged_update(&active_exe)
            .expect("should fall back to unique backup path")
            .expect("staged update should be applied");
        assert_ne!(applied.backup_path, blocked_bak);
        assert_eq!(fs::read(&applied.backup_path).unwrap(), b"old-binary");
        assert_eq!(fs::read(&active_exe).unwrap(), new_bytes);
    }
}
