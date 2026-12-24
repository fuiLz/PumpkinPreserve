---
name: paper-plugin-migration
description: Workflow for porting Paper/Bukkit plugin capabilities to PumpkinPreserve using the dual-track Native Rust and Wasm/WIT v0.2 plugin APIs without regressing server performance. Load when adding plugin events, APIs, schedulers, PDC/metadata, or auditing Paper plugin gaps.
---

# Paper Plugin Capability Migration

This fork targets **feature equivalence** with Paper plugins (renaming APIs is fine), using a **dual-track** model:

- **Native Rust API** (`crates/pumpkin-core/src/plugin/api/`): Zero boundary overhead; preferred for high-frequency events (redstone, physics, anti-cheat, region protection, core economies/permissions).
- **Wasm/WIT `v0.2`** (`crates/pumpkin-plugin-wit/v0.2/`, `crates/pumpkin-wasm-host/`, `crates/pumpkin-plugin-api/`): Sandboxed, multi-language SDK; keep general capabilities in sync.

## Hard rules

1. **Zero-overhead hot paths.** Never construct event payloads or clone `Arc<World>` inside tick/redstone/physics/packet/entity loops unless a listener exists. Add high-frequency events to `HotEvent` in `crates/pumpkin-core/src/plugin/mod.rs`, guard with `has_hot_event(...)`, and dispatch with `fire_blocking_lazy(...)`.
2. **License boundary.** Server crates are GPL-3.0; `pumpkin-plugin-api`, `pumpkin-plugin-wit`, and `pumpkin-plugin-utils` are MIT OR Apache-2.0. Never copy server code into those crates.
3. **WIT v0.1 is frozen.** Add new interfaces/events only in `v0.2`. Prefer additive changes and follow `crates/pumpkin-plugin-wit/AGENTS.md` (no builder methods returning the same resource).
4. **Never block Tokio or hold locks across dispatch.** Synchronous blocking events can run on simulation threads or via `block_in_place`; release entity/chunk/DashMap guards before firing events.

## Checklist when adding or wiring an event / API

1. Check `docs/plugin-api-audit.md` and `crates/pumpkin-core/src/plugin/api/events/` to see whether the event already exists.
2. Wire the event in `pumpkin-core` at the exact point after preconditions that can still fail, honoring `cancelled` and mutable fields (such as `new_current` on `BlockRedstoneEvent`).
3. If the event is hot, add/reuse a `HotEvent` bit and `fire_blocking_lazy`.
4. Expose the equivalent capability in:
   - `crates/pumpkin-plugin-wit/v0.2/` (WIT definition)
   - `crates/pumpkin-wasm-host/` (host bindings and event bridge in `src/events/`)
   - `crates/pumpkin-plugin-api/` (Rust SDK surface)
   - `crates/pumpkin-plugin-runtime/` (only if runtime wiring changes)
5. Regenerate generated WIT/packet mappings:
   ```powershell
   cargo run --locked -p pumpkin-codegen -- wit
   ```
6. Bump `PLUGIN_API_VERSION` in `crates/pumpkin-core/src/plugin/mod.rs` if Native ABI layout or public plugin traits changed incompatibly.
7. Update `docs/paper-api-matrix.md` and re-run `tools/audit-plugin-events.ps1` if event coverage changed.

## Common Paper-to-Pumpkin Mapping

| Paper / Bukkit concept | PumpkinPreserve equivalent |
| :--- | :--- |
| `Listener` + `EventHandler` + `EventPriority` | Native `EventRwHandler` / `EventRoHandler` + `EventPriority` |
| `BlockRedstoneEvent`, `BlockPhysicsEvent`, etc. | `crates/pumpkin-core/src/plugin/api/events/block/` (guarded by `HotEvent`) |
| `ItemMeta` / `NamespacedKey` | Item Data Components |
| `PersistentDataContainer` (PDC) | Plugin/custom NBT key-value API (audit gap in `docs/paper-api-matrix.md`) |
| `BukkitScheduler` / Paper `RegionScheduler` | `crates/pumpkin-scheduler` + server/world tick hooks |
| Adventure `Component` | Pumpkin `TextComponent` |
| `InventoryHolder` / GUI menus | Inventory API + cancelable click/drag events |
| Vault / `ServicesManager` | Service registry pattern (audit gap in `docs/paper-api-matrix.md`) |
