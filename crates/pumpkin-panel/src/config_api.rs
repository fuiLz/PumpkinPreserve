use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

/// Key user-facing server settings exposed as plain-language controls in the panel UI.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct ConfigSummary {
    pub motd: String,
    pub max_players: i64,
    pub view_distance: i64,
    pub simulation_distance: i64,
    pub online_mode: bool,
    pub bedrock_enabled: bool,
    pub proxy_enabled: bool,
    pub strict_serial_tick_order: bool,
    pub accepts_transfers: bool,
    pub knockback_reach: f64,
    pub panel_enabled: bool,
    pub panel_address: String,
}

pub fn read_raw_config(root: &Path) -> Result<String, String> {
    let path = root.join("pumpkin.toml");
    std::fs::read_to_string(&path).map_err(|e| format!("Failed to read pumpkin.toml: {e}"))
}

/// Validates TOML syntax, backs up `pumpkin.toml` to `pumpkin.toml.bak`, and writes atomically.
pub fn write_raw_config(root: &Path, content: &str) -> Result<(), String> {
    let _: toml::Value =
        toml::from_str(content).map_err(|e| format!("Invalid TOML syntax: {e}"))?;
    let path = root.join("pumpkin.toml");
    if path.exists() {
        let bak = root.join("pumpkin.toml.bak");
        let _ = std::fs::copy(&path, &bak);
    }
    crate::files::write_bytes_atomic(&path, content.as_bytes())
}

pub fn read_summary(root: &Path) -> Result<ConfigSummary, String> {
    let raw = read_raw_config(root)?;
    let doc: toml::Value =
        toml::from_str(&raw).map_err(|e| format!("Failed to parse pumpkin.toml: {e}"))?;

    let java = doc.get("networking").and_then(|n| n.get("java"));
    let bedrock = doc.get("networking").and_then(|n| n.get("bedrock"));
    let proxy = doc.get("networking").and_then(|n| n.get("proxy"));
    let parity = doc.get("parity");
    let islands = doc.get("world").and_then(|w| w.get("entity_islands"));
    let panel = doc.get("panel");

    Ok(ConfigSummary {
        motd: java
            .and_then(|j| j.get("motd"))
            .and_then(toml::Value::as_str)
            .unwrap_or("A blazingly fast Pumpkin server!")
            .to_string(),
        max_players: java
            .and_then(|j| j.get("max_players"))
            .and_then(toml::Value::as_integer)
            .unwrap_or(20),
        view_distance: java
            .and_then(|j| j.get("view_distance"))
            .and_then(toml::Value::as_integer)
            .unwrap_or(10),
        simulation_distance: java
            .and_then(|j| j.get("simulation_distance"))
            .and_then(toml::Value::as_integer)
            .unwrap_or(10),
        online_mode: java
            .and_then(|j| j.get("online_mode"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(true),
        bedrock_enabled: bedrock
            .and_then(|b| b.get("enabled"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        proxy_enabled: proxy
            .and_then(|p| p.get("enabled"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        strict_serial_tick_order: parity
            .and_then(|p| p.get("strict_serial_tick_order"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(true),
        accepts_transfers: doc
            .get("accepts_transfers")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        knockback_reach: islands
            .and_then(|i| i.get("knockback_reach"))
            .and_then(toml::Value::as_float)
            .unwrap_or(4.0),
        panel_enabled: panel
            .and_then(|p| p.get("enabled"))
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
        panel_address: panel
            .and_then(|p| p.get("address"))
            .and_then(toml::Value::as_str)
            .unwrap_or("127.0.0.1:25590")
            .to_string(),
    })
}

pub fn update_summary(root: &Path, summary: &ConfigSummary) -> Result<(), String> {
    if summary
        .panel_address
        .parse::<std::net::SocketAddr>()
        .is_err()
    {
        return Err(format!(
            "Invalid panel_address '{}': expected IP:port (e.g. 127.0.0.1:25590)",
            summary.panel_address
        ));
    }
    let raw = read_raw_config(root)?;
    let mut updates: Vec<(&str, &str, String)> = vec![
        ("", "accepts_transfers", summary.accepts_transfers.to_string()),
        (
            "networking.java",
            "motd",
            format_toml_string(&summary.motd),
        ),
        (
            "networking.java",
            "max_players",
            summary.max_players.clamp(0, 100_000).to_string(),
        ),
        (
            "networking.java",
            "view_distance",
            summary.view_distance.clamp(2, 64).to_string(),
        ),
        (
            "networking.java",
            "simulation_distance",
            summary.simulation_distance.clamp(2, 64).to_string(),
        ),
        (
            "networking.java",
            "online_mode",
            summary.online_mode.to_string(),
        ),
    ];
    if summary.online_mode {
        updates.push(("networking.java", "encryption", "true".to_string()));
    }
    updates.extend([
        (
            "networking.bedrock",
            "enabled",
            summary.bedrock_enabled.to_string(),
        ),
        (
            "networking.proxy",
            "enabled",
            summary.proxy_enabled.to_string(),
        ),
        (
            "parity",
            "strict_serial_tick_order",
            summary.strict_serial_tick_order.to_string(),
        ),
        (
            "world.entity_islands",
            "knockback_reach",
            toml::Value::Float(summary.knockback_reach.clamp(1.0, 256.0)).to_string(),
        ),
        ("panel", "enabled", summary.panel_enabled.to_string()),
        (
            "panel",
            "address",
            format_toml_string(&summary.panel_address),
        ),
    ]);

    let patched = patch_toml_values(&raw, &updates)?;
    write_raw_config(root, &patched)
}

pub fn set_plugin_enabled(root: &Path, plugin_name: &str, enabled: bool) -> Result<(), String> {
    if plugin_name.trim().is_empty() {
        return Err("Plugin name cannot be empty".to_string());
    }
    let raw = read_raw_config(root)?;
    let section = format!("plugins.overrides.{}", format_toml_key(plugin_name));
    let updates = [(section.as_str(), "enabled", enabled.to_string())];
    let patched = patch_toml_values(&raw, &updates)?;
    write_raw_config(root, &patched)
}

pub fn save_panel_password_hash(root: &Path, password_hash: &str) -> Result<(), String> {
    let raw = read_raw_config(root)?;
    let updates = [(
        "panel",
        "password_hash",
        format_toml_string(password_hash),
    )];
    let patched = patch_toml_values(&raw, &updates)?;
    write_raw_config(root, &patched)
}

pub fn save_panel_wizard_settings(
    root: &Path,
    enabled: bool,
    prompted: bool,
    token: &str,
) -> Result<(), String> {
    let raw = if root.join("pumpkin.toml").exists() {
        read_raw_config(root)?
    } else {
        String::new()
    };
    let updates = [
        ("panel", "enabled", enabled.to_string()),
        ("panel", "prompted", prompted.to_string()),
        ("panel", "token", format_toml_string(token)),
    ];
    let patched = patch_toml_values(&raw, &updates)?;
    write_raw_config(root, &patched)
}

#[must_use]
pub fn read_plugin_overrides(root: &Path) -> HashMap<String, bool> {
    let mut map = HashMap::new();
    let Ok(raw) = read_raw_config(root) else {
        return map;
    };
    let Ok(doc) = toml::from_str::<toml::Value>(&raw) else {
        return map;
    };
    let Some(overrides) = doc
        .get("plugins")
        .and_then(|p| p.get("overrides"))
        .and_then(toml::Value::as_table)
    else {
        return map;
    };
    for (name, val) in overrides {
        if let Some(enabled) = val.get("enabled").and_then(toml::Value::as_bool) {
            map.insert(name.clone(), enabled);
        }
    }
    map
}

fn format_toml_string(val: &str) -> String {
    toml::Value::String(val.to_string()).to_string()
}

fn format_toml_key(key: &str) -> String {
    if !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        key.to_string()
    } else {
        format_toml_string(key)
    }
}

/// Applies targeted key/value updates to a TOML document in place while preserving
/// existing comments, blank lines, and formatting, then validates the result.
pub fn patch_toml_values(raw: &str, updates: &[(&str, &str, String)]) -> Result<String, String> {
    let _: toml::Value =
        toml::from_str(raw).map_err(|e| format!("Failed to parse pumpkin.toml: {e}"))?;

    let eol = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();

    for (section, key, rendered_value) in updates {
        let normalized_section = normalize_section_name(section);
        apply_single_toml_patch(&mut lines, &normalized_section, key, rendered_value);
    }

    let mut out = lines.join(eol);
    if !out.is_empty() {
        out.push_str(eol);
    }
    let _: toml::Value =
        toml::from_str(&out).map_err(|e| format!("Patched TOML failed validation: {e}"))?;
    Ok(out)
}

fn apply_single_toml_patch(
    lines: &mut Vec<String>,
    target_section: &str,
    target_key: &str,
    rendered_value: &str,
) {
    let formatted_key = format_toml_key(target_key);
    let mut current_section = String::new();
    let mut section_found = target_section.is_empty();
    let mut section_header_idx = 0usize;
    let mut section_end_idx = 0usize;

    for (idx, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("[[") {
            current_section = "[[".to_string();
            continue;
        }
        if let Some(sec) = parse_section_header(line) {
            current_section = sec;
            if current_section == target_section {
                section_found = true;
                section_header_idx = idx + 1;
                section_end_idx = idx + 1;
            }
            continue;
        }
        if current_section == target_section {
            section_end_idx = idx + 1;
            if let Some(eq_idx) = find_equals_outside_quotes(line) {
                let lhs = &line[..eq_idx];
                let key_raw = lhs.trim();
                if key_raw == target_key || key_raw == formatted_key {
                    let indent_len = lhs.len() - lhs.trim_start().len();
                    let indent = &lhs[..indent_len];
                    let rhs = &line[eq_idx + 1..];
                    let trailing_comment = find_inline_comment_start(rhs).map_or_else(
                        String::new,
                        |comment_idx| {
                            let ws_start = rhs[..comment_idx].trim_end().len();
                            let comment = &rhs[ws_start..];
                            if comment.starts_with('#') {
                                format!(" {comment}")
                            } else {
                                comment.to_string()
                            }
                        },
                    );
                    lines[idx] = format!("{indent}{key_raw} = {rendered_value}{trailing_comment}");
                    return;
                }
            }
        }
    }

    if section_found {
        let mut insert_idx = section_end_idx;
        while insert_idx > section_header_idx && lines[insert_idx - 1].trim().is_empty() {
            insert_idx -= 1;
        }
        lines.insert(insert_idx, format!("{formatted_key} = {rendered_value}"));
    } else {
        if lines.last().is_some_and(|l| !l.trim().is_empty()) {
            lines.push(String::new());
        }
        lines.push(format!("[{target_section}]"));
        lines.push(format!("{formatted_key} = {rendered_value}"));
    }
}

fn parse_section_header(line: &str) -> Option<String> {
    let trimmed = line.trim();
    if !trimmed.starts_with('[') || trimmed.starts_with("[[") {
        return None;
    }
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let mut close_idx = None;
    for (offset, ch) in trimmed[1..].char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                ']' => {
                    close_idx = Some(1 + offset);
                    break;
                }
                _ => {}
            }
        }
    }
    let end = close_idx?;
    let rest = trimmed[end + 1..].trim();
    if !rest.is_empty() && !rest.starts_with('#') {
        return None;
    }
    Some(normalize_section_name(trimmed[1..end].trim()))
}

fn normalize_section_name(raw: &str) -> String {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in raw.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '.' => {
                    parts.push(raw[start..idx].trim());
                    start = idx + 1;
                }
                _ => {}
            }
        }
    }
    parts.push(raw[start..].trim());
    parts.join(".")
}

fn find_equals_outside_quotes(line: &str) -> Option<usize> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return None,
                '=' => return Some(idx),
                _ => {}
            }
        }
    }
    None
}

fn find_inline_comment_start(s: &str) -> Option<usize> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return Some(idx),
                _ => {}
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_raw_config_rejects_invalid_toml_and_creates_backup() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("pumpkin.toml");
        std::fs::write(&cfg, "accepts_transfers = false\n").unwrap();

        assert!(write_raw_config(dir.path(), "invalid = [toml").is_err());
        assert_eq!(
            std::fs::read_to_string(&cfg).unwrap(),
            "accepts_transfers = false\n"
        );

        write_raw_config(dir.path(), "accepts_transfers = true\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join("pumpkin.toml.bak")).unwrap(),
            "accepts_transfers = false\n"
        );
    }

    #[test]
    fn update_summary_validates_panel_address_and_enables_encryption() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("pumpkin.toml");
        std::fs::write(
            &cfg,
            "[networking.java]\nonline_mode = false\nencryption = false\n",
        )
        .unwrap();

        let mut summary = read_summary(dir.path()).unwrap();
        summary.panel_address = "not-a-socket-addr".into();
        assert!(update_summary(dir.path(), &summary).is_err());

        summary.panel_address = "127.0.0.1:25590".into();
        summary.online_mode = true;
        update_summary(dir.path(), &summary).unwrap();

        let updated: toml::Value = toml::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        let java = updated
            .get("networking")
            .and_then(|n| n.get("java"))
            .unwrap();
        assert_eq!(
            java.get("online_mode").and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            java.get("encryption").and_then(toml::Value::as_bool),
            Some(true)
        );
    }

    #[test]
    fn comment_preserving_updates_keep_comments_across_all_mutators() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("pumpkin.toml");
        let initial = "\
# Top-level header comment
accepts_transfers = false # keep inline transfer comment

# Java networking settings
[networking.java]
# MOTD explanation
motd = \"Old MOTD\" # keep inline motd comment
max_players = 20
online_mode = false
encryption = false

[panel]
# Embedded panel comment
enabled = false
";
        std::fs::write(&cfg, initial).unwrap();

        let mut summary = read_summary(dir.path()).unwrap();
        summary.accepts_transfers = true;
        summary.motd = "New \"Quoted\" MOTD".into();
        summary.max_players = 50;
        summary.online_mode = true;
        summary.panel_enabled = true;
        summary.panel_address = "127.0.0.1:25595".into();
        update_summary(dir.path(), &summary).unwrap();

        set_plugin_enabled(dir.path(), "my_plugin", false).unwrap();
        save_panel_password_hash(dir.path(), "pbkdf2_sha256$100000$aa$bb").unwrap();
        save_panel_wizard_settings(dir.path(), true, true, "secret-token-123").unwrap();

        let final_raw = std::fs::read_to_string(&cfg).unwrap();
        for comment in [
            "# Top-level header comment",
            "# keep inline transfer comment",
            "# Java networking settings",
            "# MOTD explanation",
            "# keep inline motd comment",
            "# Embedded panel comment",
        ] {
            assert!(
                final_raw.contains(comment),
                "expected comment '{comment}' to be preserved in:\n{final_raw}"
            );
        }

        let parsed: toml::Value = toml::from_str(&final_raw).unwrap();
        assert_eq!(
            parsed
                .get("accepts_transfers")
                .and_then(toml::Value::as_bool),
            Some(true)
        );
        let java = parsed
            .get("networking")
            .and_then(|n| n.get("java"))
            .unwrap();
        assert_eq!(
            java.get("motd").and_then(toml::Value::as_str),
            Some("New \"Quoted\" MOTD")
        );
        assert_eq!(
            java.get("max_players").and_then(toml::Value::as_integer),
            Some(50)
        );
        assert_eq!(
            java.get("encryption").and_then(toml::Value::as_bool),
            Some(true)
        );

        let panel = parsed.get("panel").unwrap();
        assert_eq!(panel.get("enabled").and_then(toml::Value::as_bool), Some(true));
        assert_eq!(
            panel.get("prompted").and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            panel.get("token").and_then(toml::Value::as_str),
            Some("secret-token-123")
        );
        assert_eq!(
            panel.get("password_hash").and_then(toml::Value::as_str),
            Some("pbkdf2_sha256$100000$aa$bb")
        );
        assert_eq!(
            panel.get("address").and_then(toml::Value::as_str),
            Some("127.0.0.1:25595")
        );

        let overrides = read_plugin_overrides(dir.path());
        assert_eq!(overrides.get("my_plugin"), Some(&false));
    }
}
