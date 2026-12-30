use serde::{Deserialize, Serialize};

/// Default GitHub repository queried for `PumpkinPreserve` releases.
pub const DEFAULT_UPDATER_REPO: &str = "fuiLz/PumpkinPreserve";

/// Configuration for automatic update checks and restart-time self-updates.
#[derive(Deserialize, Serialize, Clone, Debug, PartialEq, Eq, toml_spanner::Toml)]
#[serde(default)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct UpdaterConfig {
    /// Whether to asynchronously check for newer releases on server startup.
    #[toml(default = Self::default().check_on_startup)]
    pub check_on_startup: bool,
    /// Whether to automatically apply a previously staged update when restarting the server.
    #[toml(default = Self::default().auto_apply_on_restart)]
    pub auto_apply_on_restart: bool,
    /// GitHub repository in `owner/name` format (default: `fuiLz/PumpkinPreserve`).
    #[toml(default = Self::default().repo)]
    pub repo: String,
    /// Whether to notify online operators in chat when a newer release is available.
    #[toml(default = Self::default().notify_ops_on_join)]
    pub notify_ops_on_join: bool,
    /// Connection timeout in milliseconds for release queries and downloads.
    #[toml(default = Self::default().connect_timeout_ms)]
    pub connect_timeout_ms: u32,
    /// Request read timeout in milliseconds for release API queries.
    #[toml(default = Self::default().read_timeout_ms)]
    pub read_timeout_ms: u32,
    /// Optional download mirror prefix (for example `https://gh-proxy.com`).
    #[toml(default = Self::default().mirror)]
    pub mirror: String,
}

impl Default for UpdaterConfig {
    fn default() -> Self {
        Self {
            check_on_startup: true,
            auto_apply_on_restart: true,
            repo: DEFAULT_UPDATER_REPO.to_string(),
            notify_ops_on_join: true,
            connect_timeout_ms: 5_000,
            read_timeout_ms: 10_000,
            mirror: String::new(),
        }
    }
}

impl UpdaterConfig {
    /// Returns the effective `owner/repo` string, falling back to [`DEFAULT_UPDATER_REPO`]
    /// if the configured value is blank.
    #[must_use]
    pub fn effective_repo(&self) -> &str {
        let trimmed = self.repo.trim();
        if trimmed.is_empty() {
            DEFAULT_UPDATER_REPO
        } else {
            trimmed
        }
    }

    /// Builds the GitHub API URL for the latest release of [`Self::effective_repo`].
    #[must_use]
    pub fn latest_release_api_url(&self) -> String {
        format!(
            "https://api.github.com/repos/{}/releases/latest",
            self.effective_repo()
        )
    }

    /// Prefixes `raw_url` with [`Self::mirror`] if a non-empty mirror is configured.
    #[must_use]
    pub fn mirrored_url(&self, raw_url: &str) -> Option<String> {
        let mirror = self.mirror.trim().trim_end_matches('/');
        if mirror.is_empty() {
            None
        } else {
            Some(format!("{mirror}/{raw_url}"))
        }
    }

    /// Builds the GitHub download URL for an asset, applying [`Self::mirror`] if configured.
    #[must_use]
    pub fn release_asset_url(&self, tag: Option<&str>, asset_name: &str) -> String {
        let repo = self.effective_repo();
        let raw = tag
            .map(str::trim)
            .filter(|t| !t.is_empty() && *t != "latest")
            .map_or_else(
                || format!("https://github.com/{repo}/releases/latest/download/{asset_name}"),
                |specific_tag| {
                    format!(
                        "https://github.com/{repo}/releases/download/{specific_tag}/{asset_name}"
                    )
                },
            );
        self.mirrored_url(&raw).unwrap_or(raw)
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_UPDATER_REPO, UpdaterConfig};
    use crate::{AdvancedConfiguration, PumpkinConfig, parse_configuration};
    use std::path::Path;

    #[test]
    fn legacy_toml_without_updater_uses_expected_defaults() {
        let legacy_toml = r#"
default_level_name = "world"
[networking.java]
max_players = 20
"#;

        let serde_cfg: PumpkinConfig = toml::from_str(legacy_toml).unwrap();
        assert!(serde_cfg.advanced.updater.check_on_startup);
        assert!(serde_cfg.advanced.updater.auto_apply_on_restart);
        assert_eq!(serde_cfg.advanced.updater.repo, "fuiLz/PumpkinPreserve");
        assert!(serde_cfg.advanced.updater.notify_ops_on_join);
        assert_eq!(serde_cfg.advanced.updater.connect_timeout_ms, 5_000);
        assert_eq!(serde_cfg.advanced.updater.read_timeout_ms, 10_000);
        assert!(serde_cfg.advanced.updater.mirror.is_empty());

        let (spanner_cfg, changed, diagnostics) =
            parse_configuration::<PumpkinConfig>(legacy_toml, Path::new("pumpkin.toml"));
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(changed);
        assert_eq!(spanner_cfg.advanced.updater, UpdaterConfig::default());

        let adv_cfg: AdvancedConfiguration = toml::from_str(legacy_toml).unwrap();
        assert!(adv_cfg.updater.check_on_startup);
        assert!(adv_cfg.updater.auto_apply_on_restart);
        assert_eq!(adv_cfg.updater.repo, DEFAULT_UPDATER_REPO);
    }

    #[test]
    fn explicit_updater_overrides_deserialize_via_serde_and_spanner() {
        let toml_src = r#"
[updater]
check_on_startup = false
auto_apply_on_restart = false
repo = "acme/CustomFork"
notify_ops_on_join = false
connect_timeout_ms = 2500
read_timeout_ms = 7500
mirror = "https://gh-proxy.example/"
extra_unknown = 123
"#;

        let serde_cfg: PumpkinConfig = toml::from_str(toml_src).unwrap();
        let (spanner_cfg, _, diagnostics) =
            parse_configuration::<PumpkinConfig>(toml_src, Path::new("pumpkin.toml"));
        assert!(diagnostics.is_empty(), "{diagnostics:?}");

        for updater in [&serde_cfg.advanced.updater, &spanner_cfg.advanced.updater] {
            assert!(!updater.check_on_startup);
            assert!(!updater.auto_apply_on_restart);
            assert_eq!(updater.repo, "acme/CustomFork");
            assert!(!updater.notify_ops_on_join);
            assert_eq!(updater.connect_timeout_ms, 2_500);
            assert_eq!(updater.read_timeout_ms, 7_500);
            assert_eq!(updater.mirror, "https://gh-proxy.example/");
        }
    }

    #[test]
    fn blank_repo_falls_back_to_default_and_mirror_is_normalized() {
        let mut cfg = UpdaterConfig {
            repo: "   ".to_string(),
            mirror: "  https://mirror.example.org///  ".to_string(),
            ..UpdaterConfig::default()
        };

        assert_eq!(cfg.effective_repo(), DEFAULT_UPDATER_REPO);
        assert_eq!(
            cfg.latest_release_api_url(),
            "https://api.github.com/repos/fuiLz/PumpkinPreserve/releases/latest"
        );
        assert_eq!(
            cfg.release_asset_url(None, "checksums.sha256"),
            "https://mirror.example.org/https://github.com/fuiLz/PumpkinPreserve/releases/latest/download/checksums.sha256"
        );
        assert_eq!(
            cfg.release_asset_url(Some("latest"), "pumpkin-X64-Linux"),
            "https://mirror.example.org/https://github.com/fuiLz/PumpkinPreserve/releases/latest/download/pumpkin-X64-Linux"
        );
        assert_eq!(
            cfg.release_asset_url(Some("  "), "pumpkin-X64-Linux"),
            "https://mirror.example.org/https://github.com/fuiLz/PumpkinPreserve/releases/latest/download/pumpkin-X64-Linux"
        );
        assert_eq!(
            cfg.release_asset_url(Some("v1.2.3"), "pumpkin-X64-Windows.exe"),
            "https://mirror.example.org/https://github.com/fuiLz/PumpkinPreserve/releases/download/v1.2.3/pumpkin-X64-Windows.exe"
        );
        assert_eq!(
            cfg.mirrored_url("https://api.github.com/repos/fuiLz/PumpkinPreserve/releases/latest"),
            Some(
                "https://mirror.example.org/https://api.github.com/repos/fuiLz/PumpkinPreserve/releases/latest"
                    .to_string()
            )
        );

        cfg.repo = "  org/repo  ".to_string();
        cfg.mirror = "   ".to_string();
        assert_eq!(cfg.mirrored_url("https://api.github.com/test"), None);
        assert_eq!(cfg.effective_repo(), "org/repo");
        assert_eq!(
            cfg.release_asset_url(Some("v2.0.0"), "checksums.sha256"),
            "https://github.com/org/repo/releases/download/v2.0.0/checksums.sha256"
        );
    }
}
