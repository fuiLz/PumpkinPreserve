use pumpkin_config::{MAX_VIEW_DISTANCE, PumpkinConfig};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;

pub const MAX_CONFIG_BYTES: usize = 1024 * 1024;
pub const REDACTED_SECRET_PLACEHOLDER: &str = "[REDACTED]";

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

/// Reads `pumpkin.toml` for API display with sensitive secrets, tokens, and password hashes redacted.
pub fn read_raw_config(root: &Path) -> Result<String, String> {
    let raw = read_raw_config_unredacted(root)?;
    redact_sensitive_toml(&raw)
}

/// Reads `pumpkin.toml` directly from disk with bounded I/O and symlink containment checks.
pub fn read_raw_config_unredacted(root: &Path) -> Result<String, String> {
    let path = crate::files::resolve_sandboxed_path(root, "pumpkin.toml")?;
    crate::files::read_text_file_bounded(&path, MAX_CONFIG_BYTES as u64)
        .map_err(|e| format!("Failed to read pumpkin.toml: {e}"))
}

/// Validates TOML syntax, `PumpkinConfig` schema compatibility, and boot-time semantic invariants
/// so the panel can never persist a config that prevents the server from starting.
pub fn validate_pumpkin_toml(content: &str) -> Result<PumpkinConfig, String> {
    if content.len() > MAX_CONFIG_BYTES {
        return Err(format!(
            "pumpkin.toml exceeds maximum size ({MAX_CONFIG_BYTES} bytes)"
        ));
    }
    if content.contains('\0') {
        return Err("pumpkin.toml must not contain NUL bytes".to_string());
    }
    let mut parsed_doc: toml::Value =
        toml::from_str(content).map_err(|e| format!("Invalid TOML syntax: {e}"))?;
    // `LevelConfig::chunk` carries `#[toml(default)]` for `toml_spanner` rather than
    // `#[serde(default)]`, so fill in its default on the temporary validation document when
    // `[world]` is partially specified (e.g. only `[world.entity_islands]`).
    if let Some(world_table) = parsed_doc.get_mut("world").and_then(toml::Value::as_table_mut)
        && !world_table.contains_key("chunk")
        && let Ok(default_chunk) =
            toml::Value::try_from(&PumpkinConfig::default().advanced.world.chunk)
    {
        world_table.insert("chunk".to_string(), default_chunk);
    }
    let cfg: PumpkinConfig = parsed_doc
        .try_into()
        .map_err(|e| format!("Invalid pumpkin.toml schema: {e}"))?;

    if !cfg.basic.tps.is_finite() || cfg.basic.tps <= 0.0 {
        return Err("basic.tps must be a finite positive number".to_string());
    }
    if cfg.advanced.networking.java.keep_alive_time == 0 {
        return Err("networking.java.keep_alive_time must be greater than 0".to_string());
    }
    let java_vd = cfg.advanced.networking.java.view_distance.get();
    if !(2..=MAX_VIEW_DISTANCE).contains(&java_vd) {
        return Err(format!(
            "networking.java.view_distance must be between 2 and {MAX_VIEW_DISTANCE}"
        ));
    }
    if cfg.advanced.networking.java.online_mode && !cfg.advanced.networking.java.encryption {
        return Err(
            "networking.java.encryption must be true when networking.java.online_mode is true"
                .to_string(),
        );
    }
    let bedrock_vd = cfg.advanced.networking.bedrock.view_distance.get();
    if !(2..=MAX_VIEW_DISTANCE).contains(&bedrock_vd) {
        return Err(format!(
            "networking.bedrock.view_distance must be between 2 and {MAX_VIEW_DISTANCE}"
        ));
    }
    if cfg.basic.allow_chat_reports && !cfg.advanced.networking.java.online_mode {
        return Err(
            "networking.java.online_mode must be true when allow_chat_reports is true".to_string(),
        );
    }
    let backup_dir = cfg.advanced.panel.backup_dir.trim();
    if backup_dir.is_empty()
        || backup_dir.starts_with(['/', '\\'])
        || backup_dir.split(['/', '\\']).any(|seg| seg == "..")
    {
        return Err("panel.backup_dir must be a safe relative directory path".to_string());
    }

    Ok(cfg)
}

/// Restores unmodified redacted secrets from disk, validates TOML syntax and `PumpkinConfig`
/// schema/invariants, backs up `pumpkin.toml` atomically to `pumpkin.toml.bak`, and writes
/// `pumpkin.toml` atomically.
pub fn write_raw_config(root: &Path, content: &str) -> Result<(), String> {
    let path = crate::files::resolve_sandboxed_path(root, "pumpkin.toml")?;
    let existing = if path.exists() {
        Some(read_raw_config_unredacted(root)?)
    } else {
        None
    };
    let restored = restore_redacted_secrets(content, existing.as_deref())?;
    validate_pumpkin_toml(&restored)?;

    if let Some(prev) = existing {
        let bak = crate::files::resolve_sandboxed_path(root, "pumpkin.toml.bak")?;
        let _ = crate::files::write_bytes_atomic(&bak, prev.as_bytes());
    }
    crate::files::write_bytes_atomic(&path, restored.as_bytes())
}

pub fn read_summary(root: &Path) -> Result<ConfigSummary, String> {
    let raw = read_raw_config_unredacted(root)?;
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
    if !summary.knockback_reach.is_finite() {
        return Err("Invalid knockback_reach: must be a finite number".to_string());
    }
    let raw = read_raw_config_unredacted(root)?;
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
    let raw = read_raw_config_unredacted(root)?;
    let section = format!("plugins.overrides.{}", format_toml_key(plugin_name));
    let updates = [(section.as_str(), "enabled", enabled.to_string())];
    let patched = patch_toml_values(&raw, &updates)?;
    write_raw_config(root, &patched)
}

pub fn save_panel_password_hash(root: &Path, password_hash: &str) -> Result<(), String> {
    let raw = read_raw_config_unredacted(root)?;
    let updates = [("panel", "password_hash", format_toml_string(password_hash))];
    let patched = patch_toml_values(&raw, &updates)?;
    write_raw_config(root, &patched)
}

pub fn save_panel_token(root: &Path, token: &str) -> Result<(), String> {
    let raw = read_raw_config_unredacted(root)?;
    let updates = [("panel", "token", format_toml_string(token))];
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
        read_raw_config_unredacted(root)?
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
    let Ok(raw) = read_raw_config_unredacted(root) else {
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

fn is_sensitive_key(key: &str) -> bool {
    let lower = unquote_toml_key(key).to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "password"
            | "password_hash"
            | "passwd"
            | "secret"
            | "token"
            | "api_key"
            | "apikey"
            | "access_key"
            | "private_key"
            | "client_secret"
            | "auth_key"
            | "content_key"
            | "webhook_secret"
            | "signing_key"
    ) || lower.ends_with("_password")
        || lower.ends_with("_password_hash")
        || lower.ends_with("_passwd")
        || lower.ends_with("_secret")
        || lower.ends_with("_token")
        || lower.ends_with("_api_key")
        || lower.ends_with("_access_key")
        || lower.ends_with("_private_key")
        || lower.ends_with("_auth_key")
        || lower.ends_with("_content_key")
}

/// Masks sensitive non-empty string fields (passwords, password hashes, tokens, API/proxy secrets)
/// in a TOML document while preserving comments and formatting whenever possible.
pub fn redact_sensitive_toml(raw: &str) -> Result<String, String> {
    let mut doc: toml::Value =
        toml::from_str(raw).map_err(|e| format!("Failed to parse pumpkin.toml: {e}"))?;

    let eol = if raw.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();
    let mut current_section = String::new();
    let mut in_array_table = false;

    for line in &mut lines {
        if line.trim_start().starts_with("[[") {
            in_array_table = true;
            current_section.clear();
            continue;
        }
        if let Some(sec) = parse_section_header(line) {
            in_array_table = false;
            current_section = sec;
            continue;
        }
        if in_array_table {
            continue;
        }
        let Some(eq_idx) = find_equals_outside_quotes(line) else {
            continue;
        };
        let lhs = &line[..eq_idx];
        let key_raw = lhs.trim();
        let full_path = combine_section_and_key(&current_section, key_raw);
        let segments = split_toml_path_segments(&full_path);
        let Some(leaf) = segments.last() else {
            continue;
        };
        if !is_sensitive_key(leaf) {
            continue;
        }
        let Some(existing_val) = lookup_toml_path(&doc, &segments).and_then(toml::Value::as_str)
        else {
            continue;
        };
        if existing_val.is_empty() || existing_val == REDACTED_SECRET_PLACEHOLDER {
            continue;
        }

        let rhs = &line[eq_idx + 1..];
        let rhs_trimmed = rhs.trim_start();
        if rhs_trimmed.starts_with("\"\"\"") || rhs_trimmed.starts_with("'''") {
            continue;
        }
        let indent_len = lhs.len() - lhs.trim_start().len();
        let indent = &lhs[..indent_len];
        let trailing_comment = extract_trailing_comment(rhs);
        let masked = format_toml_string(REDACTED_SECRET_PLACEHOLDER);
        *line = format!("{indent}{key_raw} = {masked}{trailing_comment}");
    }

    let mut out = lines.join(eol);
    if !out.is_empty() {
        out.push_str(eol);
    }

    if let Ok(parsed) = toml::from_str::<toml::Value>(&out)
        && !has_unredacted_secret(&parsed)
    {
        return Ok(out);
    }

    // Fallback for multiline strings, inline tables, or arrays of tables so secrets never leak.
    redact_value_in_place(&mut doc);
    toml::to_string_pretty(&doc).map_err(|e| format!("Failed to serialize redacted TOML: {e}"))
}

#[derive(Clone, Debug)]
enum PathStep {
    Key(String),
    Index(usize),
}

/// Restores any unmodified `REDACTED_SECRET_PLACEHOLDER` values on sensitive keys from `existing`.
pub fn restore_redacted_secrets(incoming: &str, existing: Option<&str>) -> Result<String, String> {
    let mut incoming_doc: toml::Value =
        toml::from_str(incoming).map_err(|e| format!("Invalid TOML syntax: {e}"))?;
    let mut redacted_paths = Vec::new();
    collect_redacted_paths(&incoming_doc, &mut Vec::new(), &mut redacted_paths);
    if redacted_paths.is_empty() {
        return Ok(incoming.to_string());
    }

    let existing_doc = existing.and_then(|s| toml::from_str::<toml::Value>(s).ok());
    let mut restorations: Vec<(Vec<PathStep>, String)> = Vec::with_capacity(redacted_paths.len());
    for path in redacted_paths {
        let existing_secret = existing_doc
            .as_ref()
            .and_then(|doc| lookup_steps(doc, &path))
            .and_then(toml::Value::as_str)
            .filter(|val| !val.is_empty());
        let Some(secret) = existing_secret else {
            return Err(format!(
                "Cannot save redacted placeholder for '{}' because no existing secret is stored",
                format_steps(&path)
            ));
        };
        restorations.push((path, secret.to_string()));
    }

    let all_plain_table_keys = restorations
        .iter()
        .all(|(steps, _)| steps.iter().all(|s| matches!(s, PathStep::Key(_))));

    if all_plain_table_keys {
        let owned_updates: Vec<(String, String, String)> = restorations
            .iter()
            .filter_map(|(steps, secret)| {
                let keys: Vec<&str> = steps
                    .iter()
                    .filter_map(|s| match s {
                        PathStep::Key(k) => Some(k.as_str()),
                        PathStep::Index(_) => None,
                    })
                    .collect();
                let (leaf, parent_parts) = keys.split_last()?;
                let section = parent_parts
                    .iter()
                    .map(|p| format_toml_key(p))
                    .collect::<Vec<_>>()
                    .join(".");
                Some((section, (*leaf).to_string(), format_toml_string(secret)))
            })
            .collect();
        let update_refs: Vec<(&str, &str, String)> = owned_updates
            .iter()
            .map(|(sec, key, val)| (sec.as_str(), key.as_str(), val.clone()))
            .collect();
        if let Ok(patched) = patch_toml_values(incoming, &update_refs)
            && let Ok(parsed) = toml::from_str::<toml::Value>(&patched)
        {
            let mut remaining = Vec::new();
            collect_redacted_paths(&parsed, &mut Vec::new(), &mut remaining);
            if remaining.is_empty() {
                return Ok(patched);
            }
        }
    }

    for (steps, secret) in restorations {
        set_steps_string(&mut incoming_doc, &steps, secret);
    }
    toml::to_string_pretty(&incoming_doc)
        .map_err(|e| format!("Failed to serialize restored TOML: {e}"))
}

fn has_unredacted_secret(value: &toml::Value) -> bool {
    match value {
        toml::Value::Table(table) => table.iter().any(|(k, v)| match v {
            toml::Value::String(s) if is_sensitive_key(k) => {
                !s.is_empty() && s != REDACTED_SECRET_PLACEHOLDER
            }
            _ => has_unredacted_secret(v),
        }),
        toml::Value::Array(arr) => arr.iter().any(has_unredacted_secret),
        _ => false,
    }
}

fn redact_value_in_place(value: &mut toml::Value) {
    match value {
        toml::Value::Table(table) => {
            for (k, v) in table.iter_mut() {
                if is_sensitive_key(k)
                    && let toml::Value::String(s) = v
                    && !s.is_empty()
                {
                    *s = REDACTED_SECRET_PLACEHOLDER.to_string();
                    continue;
                }
                redact_value_in_place(v);
            }
        }
        toml::Value::Array(arr) => {
            for item in arr {
                redact_value_in_place(item);
            }
        }
        _ => {}
    }
}

fn collect_redacted_paths(
    value: &toml::Value,
    prefix: &mut Vec<PathStep>,
    out: &mut Vec<Vec<PathStep>>,
) {
    match value {
        toml::Value::Table(table) => {
            for (k, v) in table {
                prefix.push(PathStep::Key(k.clone()));
                if is_sensitive_key(k)
                    && let toml::Value::String(s) = v
                    && s == REDACTED_SECRET_PLACEHOLDER
                {
                    out.push(prefix.clone());
                } else {
                    collect_redacted_paths(v, prefix, out);
                }
                prefix.pop();
            }
        }
        toml::Value::Array(arr) => {
            for (idx, item) in arr.iter().enumerate() {
                prefix.push(PathStep::Index(idx));
                collect_redacted_paths(item, prefix, out);
                prefix.pop();
            }
        }
        _ => {}
    }
}

fn lookup_steps<'a>(mut value: &'a toml::Value, steps: &[PathStep]) -> Option<&'a toml::Value> {
    for step in steps {
        match step {
            PathStep::Key(k) => value = value.as_table()?.get(k)?,
            PathStep::Index(i) => value = value.as_array()?.get(*i)?,
        }
    }
    Some(value)
}

fn set_steps_string(mut value: &mut toml::Value, steps: &[PathStep], secret: String) {
    for step in steps {
        match step {
            PathStep::Key(k) => {
                let Some(next) = value.as_table_mut().and_then(|t| t.get_mut(k)) else {
                    return;
                };
                value = next;
            }
            PathStep::Index(i) => {
                let Some(next) = value.as_array_mut().and_then(|a| a.get_mut(*i)) else {
                    return;
                };
                value = next;
            }
        }
    }
    *value = toml::Value::String(secret);
}

fn format_steps(steps: &[PathStep]) -> String {
    let mut out = String::new();
    for step in steps {
        match step {
            PathStep::Key(k) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(k);
            }
            PathStep::Index(i) => {
                out.push('[');
                out.push_str(&i.to_string());
                out.push(']');
            }
        }
    }
    out
}

fn combine_section_and_key(section: &str, key_raw: &str) -> String {
    let normalized_key = normalize_section_name(key_raw);
    if section.is_empty() {
        normalized_key
    } else {
        format!("{section}.{normalized_key}")
    }
}

fn split_toml_path_segments(path: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut start = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in path.char_indices() {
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
                    segments.push(unquote_toml_key(path[start..idx].trim()));
                    start = idx + 1;
                }
                _ => {}
            }
        }
    }
    let tail = path[start..].trim();
    if !tail.is_empty() {
        segments.push(unquote_toml_key(tail));
    }
    segments
}

fn unquote_toml_key(key: &str) -> String {
    let trimmed = key.trim();
    if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
        toml::from_str::<toml::Value>(&format!("k = {trimmed}"))
            .ok()
            .and_then(|v| v.get("k").and_then(toml::Value::as_str).map(str::to_string))
            .unwrap_or_else(|| trimmed[1..trimmed.len() - 1].to_string())
    } else if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
        trimmed[1..trimmed.len() - 1].to_string()
    } else {
        trimmed.to_string()
    }
}

fn lookup_toml_path<'a>(mut value: &'a toml::Value, segments: &[String]) -> Option<&'a toml::Value> {
    for seg in segments {
        value = value.as_table()?.get(seg)?;
    }
    Some(value)
}

fn extract_trailing_comment(rhs: &str) -> String {
    find_inline_comment_start(rhs).map_or_else(String::new, |comment_idx| {
        let ws_start = rhs[..comment_idx].trim_end().len();
        let comment = &rhs[ws_start..];
        if comment.starts_with('#') {
            format!(" {comment}")
        } else {
            comment.to_string()
        }
    })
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
    let target_full_path = combine_section_and_key(target_section, target_key);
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
        }
        if let Some(eq_idx) = find_equals_outside_quotes(line) {
            let lhs = &line[..eq_idx];
            let key_raw = lhs.trim();
            let direct_match = current_section == target_section
                && (key_raw == target_key || key_raw == formatted_key);
            let dotted_match = current_section != "[["
                && combine_section_and_key(&current_section, key_raw) == target_full_path;
            if direct_match || dotted_match {
                let indent_len = lhs.len() - lhs.trim_start().len();
                let indent = &lhs[..indent_len];
                let rhs = &line[eq_idx + 1..];
                let trailing_comment = extract_trailing_comment(rhs);
                lines[idx] = format!("{indent}{key_raw} = {rendered_value}{trailing_comment}");
                return;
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
    fn write_raw_config_rejects_schema_and_boot_invariant_violations() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("pumpkin.toml");
        let original = "accepts_transfers = false\n";
        std::fs::write(&cfg, original).unwrap();

        for bad in [
            // Wrong field type
            "[networking.java]\nmax_players = \"twenty\"\n",
            // Invalid socket address
            "[panel]\naddress = \"not-an-address\"\n",
            // keep_alive_time == 0 panics on boot
            "[networking.java]\nkeep_alive_time = 0\n",
            // view_distance out of bounds panics on boot
            "[networking.java]\nview_distance = 1\n",
            "[networking.java]\nview_distance = 128\n",
            "[networking.bedrock]\nview_distance = 1\n",
            // online_mode without encryption panics on boot
            "[networking.java]\nonline_mode = true\nencryption = false\n",
            // allow_chat_reports without online_mode panics on boot
            "allow_chat_reports = true\n[networking.java]\nonline_mode = false\n",
            // Non-positive TPS
            "tps = 0.0\n",
            // Unsafe backup dir traversal
            "[panel]\nbackup_dir = \"../outside\"\n",
        ] {
            assert!(
                write_raw_config(dir.path(), bad).is_err(),
                "expected invalid config to be rejected:\n{bad}"
            );
            assert_eq!(
                std::fs::read_to_string(&cfg).unwrap(),
                original,
                "existing config must remain untouched after rejected write"
            );
        }
    }

    #[test]
    fn sensitive_fields_are_redacted_on_read_and_preserved_on_write() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("pumpkin.toml");
        let initial = "\
# Main config
accepts_transfers = false

[panel]
enabled = true
token = \"super-secret-panel-token-40chars\" # inline comment
password_hash = \"pbkdf2_sha256$100000$00112233445566778899aabbccddeeff$00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff\"

[networking.management]
enabled = false
secret = \"msmp-secret-value\"

[networking.proxy.velocity]
enabled = true
secret = \"velocity-shared-secret\"

[networking.proxy.bungeecord]
enabled = false
secret = \"\"

[networking.proxy.vine]
enabled = false
public_key = \"0123456789abcdef\"
secret = \"vine-shared-secret\"

[plugins.overrides.demo.environment]
API_KEY = \"plugin-secret-key\"
MODE = \"prod\"
";
        std::fs::write(&cfg, initial).unwrap();

        let redacted = read_raw_config(dir.path()).unwrap();
        for leaked in [
            "super-secret-panel-token-40chars",
            "pbkdf2_sha256$100000$",
            "msmp-secret-value",
            "velocity-shared-secret",
            "vine-shared-secret",
            "plugin-secret-key",
        ] {
            assert!(
                !redacted.contains(leaked),
                "secret '{leaked}' must not appear in redacted config:\n{redacted}"
            );
        }
        assert!(redacted.contains("# Main config"));
        assert!(redacted.contains("# inline comment"));
        assert!(redacted.contains("public_key = \"0123456789abcdef\""));
        assert!(redacted.contains("MODE = \"prod\""));
        assert!(redacted.contains("secret = \"\""));

        // Edit a non-secret field and rotate one secret while leaving the others redacted
        let edited = redacted
            .replace("accepts_transfers = false", "accepts_transfers = true")
            .replace(
                "[networking.proxy.velocity]\nenabled = true\nsecret = \"[REDACTED]\"",
                "[networking.proxy.velocity]\nenabled = true\nsecret = \"new-velocity-secret\"",
            );
        write_raw_config(dir.path(), &edited).unwrap();

        let on_disk = read_raw_config_unredacted(dir.path()).unwrap();
        let parsed: toml::Value = toml::from_str(&on_disk).unwrap();
        assert_eq!(
            parsed
                .get("accepts_transfers")
                .and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            parsed["panel"]["token"].as_str(),
            Some("super-secret-panel-token-40chars")
        );
        assert!(
            parsed["panel"]["password_hash"]
                .as_str()
                .unwrap()
                .starts_with("pbkdf2_sha256$100000$")
        );
        assert_eq!(
            parsed["networking"]["management"]["secret"].as_str(),
            Some("msmp-secret-value")
        );
        assert_eq!(
            parsed["networking"]["proxy"]["velocity"]["secret"].as_str(),
            Some("new-velocity-secret")
        );
        assert_eq!(
            parsed["networking"]["proxy"]["vine"]["secret"].as_str(),
            Some("vine-shared-secret")
        );
        assert_eq!(
            parsed["plugins"]["overrides"]["demo"]["environment"]["API_KEY"].as_str(),
            Some("plugin-secret-key")
        );

        // Saving a redacted placeholder for a field with no stored secret must fail
        let bogus = redacted.replace("secret = \"\"", "secret = \"[REDACTED]\"");
        assert!(write_raw_config(dir.path(), &bogus).is_err());
    }

    #[test]
    fn redact_handles_inline_tables_and_dotted_keys() {
        let raw = "\
panel.token = \"dotted-secret\"
[networking.proxy]
velocity = { enabled = true, secret = \"inline-secret\" }
";
        let redacted = redact_sensitive_toml(raw).unwrap();
        assert!(!redacted.contains("dotted-secret"));
        assert!(!redacted.contains("inline-secret"));

        let restored = restore_redacted_secrets(&redacted, Some(raw)).unwrap();
        let parsed: toml::Value = toml::from_str(&restored).unwrap();
        assert_eq!(parsed["panel"]["token"].as_str(), Some("dotted-secret"));
        assert_eq!(
            parsed["networking"]["proxy"]["velocity"]["secret"].as_str(),
            Some("inline-secret")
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
        summary.knockback_reach = f64::NAN;
        assert!(update_summary(dir.path(), &summary).is_err());

        summary.knockback_reach = 4.0;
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
        save_panel_token(dir.path(), "rotated-token-456").unwrap();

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
        assert_eq!(
            panel.get("enabled").and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            panel.get("prompted").and_then(toml::Value::as_bool),
            Some(true)
        );
        assert_eq!(
            panel.get("token").and_then(toml::Value::as_str),
            Some("rotated-token-456")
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
