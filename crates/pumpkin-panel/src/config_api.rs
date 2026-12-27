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
    let mut doc: toml::Value =
        toml::from_str(&raw).map_err(|e| format!("Failed to parse pumpkin.toml: {e}"))?;
    let Some(root_table) = doc.as_table_mut() else {
        return Err("pumpkin.toml root must be a table".to_string());
    };

    root_table.insert(
        "accepts_transfers".to_string(),
        toml::Value::Boolean(summary.accepts_transfers),
    );

    let networking = ensure_table(root_table, "networking")
        .ok_or_else(|| "Failed to access [networking]".to_string())?;
    let java = ensure_table(networking, "java")
        .ok_or_else(|| "Failed to access [networking.java]".to_string())?;
    java.insert(
        "motd".to_string(),
        toml::Value::String(summary.motd.clone()),
    );
    java.insert(
        "max_players".to_string(),
        toml::Value::Integer(summary.max_players.clamp(0, 100_000)),
    );
    java.insert(
        "view_distance".to_string(),
        toml::Value::Integer(summary.view_distance.clamp(2, 64)),
    );
    java.insert(
        "simulation_distance".to_string(),
        toml::Value::Integer(summary.simulation_distance.clamp(2, 64)),
    );
    java.insert(
        "online_mode".to_string(),
        toml::Value::Boolean(summary.online_mode),
    );
    if summary.online_mode {
        java.insert("encryption".to_string(), toml::Value::Boolean(true));
    }

    let bedrock = ensure_table(networking, "bedrock")
        .ok_or_else(|| "Failed to access [networking.bedrock]".to_string())?;
    bedrock.insert(
        "enabled".to_string(),
        toml::Value::Boolean(summary.bedrock_enabled),
    );

    let proxy = ensure_table(networking, "proxy")
        .ok_or_else(|| "Failed to access [networking.proxy]".to_string())?;
    proxy.insert(
        "enabled".to_string(),
        toml::Value::Boolean(summary.proxy_enabled),
    );

    let parity = ensure_table(root_table, "parity")
        .ok_or_else(|| "Failed to access [parity]".to_string())?;
    parity.insert(
        "strict_serial_tick_order".to_string(),
        toml::Value::Boolean(summary.strict_serial_tick_order),
    );

    let world =
        ensure_table(root_table, "world").ok_or_else(|| "Failed to access [world]".to_string())?;
    let islands = ensure_table(world, "entity_islands")
        .ok_or_else(|| "Failed to access [world.entity_islands]".to_string())?;
    islands.insert(
        "knockback_reach".to_string(),
        toml::Value::Float(summary.knockback_reach.clamp(1.0, 256.0)),
    );

    let panel =
        ensure_table(root_table, "panel").ok_or_else(|| "Failed to access [panel]".to_string())?;
    panel.insert(
        "enabled".to_string(),
        toml::Value::Boolean(summary.panel_enabled),
    );
    panel.insert(
        "address".to_string(),
        toml::Value::String(summary.panel_address.clone()),
    );

    let serialized =
        toml::to_string_pretty(&doc).map_err(|e| format!("Failed to serialize TOML: {e}"))?;
    write_raw_config(root, &serialized)
}

pub fn set_plugin_enabled(root: &Path, plugin_name: &str, enabled: bool) -> Result<(), String> {
    let raw = read_raw_config(root)?;
    let mut doc: toml::Value =
        toml::from_str(&raw).map_err(|e| format!("Failed to parse pumpkin.toml: {e}"))?;
    let Some(root_table) = doc.as_table_mut() else {
        return Err("pumpkin.toml root must be a table".to_string());
    };
    let plugins = ensure_table(root_table, "plugins")
        .ok_or_else(|| "Failed to access [plugins]".to_string())?;
    let overrides = ensure_table(plugins, "overrides")
        .ok_or_else(|| "Failed to access [plugins.overrides]".to_string())?;
    let entry = ensure_table(overrides, plugin_name)
        .ok_or_else(|| "Failed to access plugin override table".to_string())?;
    entry.insert("enabled".to_string(), toml::Value::Boolean(enabled));

    let serialized =
        toml::to_string_pretty(&doc).map_err(|e| format!("Failed to serialize TOML: {e}"))?;
    write_raw_config(root, &serialized)
}

pub fn save_panel_password_hash(root: &Path, password_hash: &str) -> Result<(), String> {
    let raw = read_raw_config(root)?;
    let mut doc: toml::Value =
        toml::from_str(&raw).map_err(|e| format!("Failed to parse pumpkin.toml: {e}"))?;
    let Some(root_table) = doc.as_table_mut() else {
        return Err("pumpkin.toml root must be a table".to_string());
    };
    let panel =
        ensure_table(root_table, "panel").ok_or_else(|| "Failed to access [panel]".to_string())?;
    panel.insert(
        "password_hash".to_string(),
        toml::Value::String(password_hash.to_string()),
    );
    let serialized =
        toml::to_string_pretty(&doc).map_err(|e| format!("Failed to serialize TOML: {e}"))?;
    write_raw_config(root, &serialized)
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

fn ensure_table<'a>(
    parent: &'a mut toml::map::Map<String, toml::Value>,
    key: &str,
) -> Option<&'a mut toml::map::Map<String, toml::Value>> {
    if !parent.get(key).is_some_and(toml::Value::is_table) {
        parent.insert(key.to_string(), toml::Value::Table(toml::map::Map::new()));
    }
    parent.get_mut(key).and_then(toml::Value::as_table_mut)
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
}
