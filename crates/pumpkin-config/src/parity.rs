use serde::{Deserialize, Serialize};

/// Configuration for vanilla parity and technical-Minecraft trade-offs.
///
/// Defaults preserve vanilla timing and mechanics while keeping malignant
/// crash/duping exploits disabled and letting server operators control
/// high-frequency plugin event overhead.
#[derive(Deserialize, Serialize, toml_spanner::Toml)]
#[serde(default)]
#[toml(ignore_unknown_fields, recoverable)]
pub struct ParityConfig {
    /// Whether `redstone_wire` fires per-block `BlockRedstoneEvent` callbacks
    /// when at least one plugin listens to `BlockRedstoneEvent`.
    ///
    /// Has zero cost when no plugin subscribes (gated by `HotEvent::BlockRedstone`).
    /// Set to `false` to prevent a listener from slowing down large redstone dust arrays
    /// while still firing events for repeaters, comparators, torches, levers, and actuators.
    #[toml(default = Self::default().redstone_fire_wire_events)]
    pub redstone_fire_wire_events: bool,

    /// Whether random ticks and non-moving block entities execute serially in strict
    /// vanilla order instead of in parallel via Rayon.
    ///
    /// Defaults to `true` to match vanilla technical-Minecraft behavior out of the box.
    /// Set to `false` on large servers if you prefer multi-threaded throughput over strict
    /// vanilla tick ordering.
    #[toml(default = Self::default().strict_serial_tick_order)]
    pub strict_serial_tick_order: bool,
}

impl Default for ParityConfig {
    fn default() -> Self {
        Self {
            redstone_fire_wire_events: true,
            strict_serial_tick_order: true,
        }
    }
}
