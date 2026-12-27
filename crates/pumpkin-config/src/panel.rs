use rand::RngExt;
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use tracing::warn;

/// Configuration for the optional embedded local web management panel.
///
/// Disabled by default (`enabled = false`) so standalone servers without the panel
/// and proxy sub-servers incur zero extra sockets, tasks, or memory overhead.
#[derive(Deserialize, Serialize, Clone, Debug, toml_spanner::Toml)]
#[serde(default)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct PanelConfig {
    /// Whether the embedded web management panel is enabled.
    #[toml(default = Self::default().enabled)]
    pub enabled: bool,
    /// Whether the first-run interactive panel prompt has already been answered.
    #[toml(default = Self::default().prompted)]
    pub prompted: bool,
    /// Bind address and port for the panel HTTP/WebSocket server (default: `127.0.0.1:25590`).
    #[toml(default = Self::default().address, with = toml_spanner::helper::parse_string)]
    pub address: SocketAddr,
    /// Auto-generated 40-character access token used to sign in to the panel.
    #[toml(default = Self::default().token)]
    pub token: String,
    /// Optional PBKDF2-HMAC-SHA256 password hash (`pbkdf2_sha256$<iters>$<salt_hex>$<hash_hex>`).
    /// When set, the password can be used in place of the random token.
    #[toml(default = Self::default().password_hash)]
    pub password_hash: String,
    /// Explicit opt-in required before binding the panel to a non-loopback address.
    /// Recommended: keep `false` and access remotely via SSH port forwarding (`ssh -L`).
    #[toml(default = Self::default().allow_remote)]
    pub allow_remote: bool,
    /// Maximum upload size in MiB for the panel file/plugin uploader.
    #[toml(default = Self::default().max_upload_mb)]
    pub max_upload_mb: u64,
    /// Maximum number of recent console log lines retained in memory for live tailing.
    #[toml(default = Self::default().log_buffer_lines)]
    pub log_buffer_lines: usize,
    /// Directory (relative to the server root) where world backup `.zip` archives are stored.
    #[toml(default = Self::default().backup_dir)]
    pub backup_dir: String,
    /// Maximum number of backup archives retained before rotating out the oldest backups.
    #[toml(default = Self::default().max_backups)]
    pub max_backups: usize,
}

impl Default for PanelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            prompted: false,
            address: SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25590),
            token: String::new(),
            password_hash: String::new(),
            allow_remote: false,
            max_upload_mb: 256,
            log_buffer_lines: 1000,
            backup_dir: "backups".to_string(),
            max_backups: 10,
        }
    }
}

impl PanelConfig {
    /// Generates a cryptographically random 40-character alphanumeric token.
    #[must_use]
    pub fn generate_token() -> String {
        const CHARSET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
        let mut rng = rand::rng();
        (0..40)
            .map(|_| {
                let idx = rng.random_range(0..CHARSET.len());
                CHARSET[idx] as char
            })
            .collect()
    }

    /// Returns the effective bind address, forcing loopback (`127.0.0.1:<port>`) when a
    /// non-loopback address is configured without `allow_remote = true`.
    #[must_use]
    pub fn effective_address(&self) -> SocketAddr {
        if !self.address.ip().is_loopback() && !self.allow_remote {
            let fallback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.address.port());
            warn!(
                "Panel address {} is non-loopback while panel.allow_remote = false; falling back to {}. Use SSH tunneling or set allow_remote = true explicitly.",
                self.address, fallback
            );
            return fallback;
        }
        self.address
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_panel_is_disabled_and_loopback() {
        let cfg = PanelConfig::default();
        assert!(!cfg.enabled);
        assert!(!cfg.prompted);
        assert!(cfg.address.ip().is_loopback());
        assert_eq!(cfg.address.port(), 25590);
        assert!(!cfg.allow_remote);
        assert_eq!(cfg.max_upload_mb, 256);
        assert_eq!(cfg.log_buffer_lines, 1000);
        assert_eq!(cfg.backup_dir, "backups");
        assert_eq!(cfg.max_backups, 10);
    }

    #[test]
    fn generate_token_has_expected_length_and_charset() {
        let token = PanelConfig::generate_token();
        assert_eq!(token.len(), 40);
        assert!(token.bytes().all(|b| b.is_ascii_alphanumeric()));
    }

    #[test]
    fn non_loopback_falls_back_when_allow_remote_is_false() {
        let mut cfg = PanelConfig {
            address: "0.0.0.0:25599".parse().unwrap(),
            allow_remote: false,
            ..Default::default()
        };
        assert_eq!(
            cfg.effective_address(),
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 25599)
        );

        cfg.allow_remote = true;
        assert_eq!(cfg.effective_address(), "0.0.0.0:25599".parse().unwrap());
    }
}
