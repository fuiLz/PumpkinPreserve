---
name: pumpkin-contributing
description: Baseline engineering rules, vanilla parity checklist, Pumpkin API caveats, and code quality standards for working in PumpkinPreserve. Load before making code changes.
---

# Working on PumpkinPreserve

Read root `AGENTS.md` first, plus any sub-directory `AGENTS.md` for the crate you touch.

## Fix the cause

Find why a bug happens before editing. Avoid extra syncing, retries, special cases, or locks that only mask a symptom.

## Vanilla parity

Parity means matching observable outcomes: results, side effects, events, packets, saved data, and visible ordering. A different internal structure is fine when it preserves behavior and performance.

- **Read the full vanilla method, never a narrow slice.** Trace local variables and overrides across the whole call chain (`Player`-only logic must not leak into shared `LivingEntity` paths).
- **Watch what you replace.** A rewritten helper can silently drop a side effect that vanilla runs in a different method.
- **Keep the order.** Check early returns and fire plugin events after checks that can still fail.
- **Translate constants.** Look up Pumpkin enums/flags/levels rather than copying Java numeric literals.
- **Know what the client predicts.** Do not double-send particles or state the client already derives from synced data (`Level.addParticle` is a no-op on `ServerLevel` while `ServerLevel.sendParticles` broadcasts).
- **Do implicit work explicitly.** Vanilla calls may load chunks or trigger updates that Pumpkin equivalents skip.
- **Mark unverified parts clearly.** If decompiled `26.4.1` source was not checked for a detail, report that explicitly instead of claiming full parity.

## Verify Pumpkin API semantics before calling

- **Trait defaults can be silent no-ops.** Confirm concrete types actually override methods like `EntityBase::get_gravity`.
- **Unloaded chunks read as air.** `World::get_block_state` returns air for unloaded chunks; guard with `has_chunks_at` before breaking, falling, floating kicks, or spawning.
- **Entity vs LivingEntity methods.** `Entity::is_alive` only checks `!is_removed()` (use `LivingEntity::is_alive` and `death_time == 0` when health/death state matters). `Entity::set_sprinting` only toggles the flag; `LivingEntity::set_sprinting` also manages the sprint speed modifier.
- **High-level wrappers vs low-level calls.** Prefer `Player::kick` (`PlayerKickEvent`), `player.damage_held_stack(...)` / `damage_item_in_slot(...)`, and `entity.spawn_at_location(...)` (`ItemSpawnEvent`) over raw low-level helpers that bypass events, stats, or sync.
- **Outgoing packets can re-enter plugins.** `PacketSentEvent` runs synchronously (`fire_blocking`) on outgoing play packets when a plugin listens. Never hold Brain/entity locks across packet sends.
- **SimulatedPlayer task spawning.** Use `Player::spawn_task` instead of `player.client.spawn_task` so async player paths work inside GameTests.
- **Post-attack and mid-iteration hooks.** Check `damage_with_context` return values and invoke `EnchantmentHelper::on_post_attack` where vanilla does. Handle mid-iteration state clearing (e.g. death or Totem of Undying).

## Shared behaviour and reuse

- Put shared vanilla base behavior in shared traits/helpers/base structs rather than duplicating per block/item/mob.
- Never special-case one type in shared code; read properties from data or a general hook.
- Search `pumpkin-core` and `pumpkin-data` before adding new enums, helpers, or lookups.
- Keep layers clean: storage, chunk formats, ray casting, and packet codecs must not branch on specific blocks, items, or mobs.

## Data, tags and properties

- Gameplay data belongs in `pumpkin-data`, generated from `assets/` via `tools/pumpkin-codegen`.
- Do not hand-edit `crates/pumpkin-data/src/generated/`.
- Use vanilla tags/properties rather than hand-maintained lists.
- Java `static final` behavior constants stay as named Rust constants with the Java name.
- No fake fallbacks when required generated data is missing.

## Plugin events

- Fire existing events at the same logical point with the same payload and honor cancellation before mutating state.
- For high-frequency events (redstone, physics, piston, inventory move, entity move, packets), always gate on `plugin_manager.has_hot_event(...)` and use `fire_blocking_lazy` before upgrading `Weak<Server>`, cloning `Arc<World>`, or constructing payloads.
- Do not let cancelled actions retry every tick in a tight loop.
- Do not fire runtime events while loading data.

## Input from disk, config and network

- Read saved NBT/TOML leniently like vanilla codecs; reset optional fields to defaults when absent so reloads do not retain stale state.
- Avoid duplicating keys written by base/blanket `NBTStorage`.
- Guard arithmetic against overflow on untrusted values, and bound allocations/lengths from network or disk.
- Preserve existing config paths and world formats.

## State, concurrency and entity islands

- Track every write/reset site for new fields (early returns, death, respawn, dimension change, reload).
- Use the world or entity random source where vanilla calls `level.getRandom()` / `entity.getRandom()`.
- Never key global caches by raw pointer address (`usize`) without guaranteed cleanup or a monotonic ID (avoid ABA collisions).
- Keep hot paths free of global locks; never hold locks or `DashMap` guards across `.await`.
- Keep `Goal::tick_reach` as narrow as sound without consuming randomness or mutating state. Do not make reach depend on whether plugins are registered.

## Plugin API

- Keep `v0.1` WIT/host frozen; new API surface goes into `v0.2` only.
- Respect the MIT OR Apache-2.0 license boundary on `pumpkin-plugin-api`, `pumpkin-plugin-wit`, and `pumpkin-plugin-utils`.
- Bump `PLUGIN_API_VERSION` in `crates/pumpkin-core/src/plugin/mod.rs` when breaking the Native ABI.

## Tests and verification

- Run `cargo fmt --check`, `cargo clippy -p <crate> --all-targets --all-features`, and `cargo nextest run -p <crate> --no-tests=pass` on affected crates.
- Keep unit tests minimal and focused on real regressions (codecs, ordering, scheduling, boundaries, cancellation/override semantics).
- Use GameTests with `--verify` for live world behavior when applicable.
- Report only checks that actually ran, and call out anything unverified.
