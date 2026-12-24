# AGENTS.md

Coding guide for this `PumpkinPreserve` fork, tailored for Antigravity. The original upstream guidelines are archived at [docs/upstream/AGENTS.upstream.md](docs/upstream/AGENTS.upstream.md) for reference when syncing with `Pumpkin-MC/Pumpkin`.

## Fork Goals

This fork builds a high-performance Rust Minecraft server targeting **Java Edition `26.4.1`**:

- **Java Edition first.** Keep Java protocol (`CURRENT_MC_VERSION` in `crates/pumpkin-data/src/generated/packet.rs`) and vanilla gameplay aligned with decompiled `26.4.1` server source. **Bedrock** is compile-only / non-regression; do not invest parity work there unless asked.
- **Vanilla redstone & mechanics without malignant exploits.** Match observable vanilla timing, ordering, QC/BUD, 1-tick sticky piston spitting, and moving blocks. Do **not** preserve crash-level update suppression or unintended duping exploits by default; gate controversial technical-MC quirks behind `crates/pumpkin-config/src/parity.rs` (`ParityConfig`).
- **Paper-equivalent plugin compatibility without tick regression.** Support dual-track plugins: **Native Rust** (zero boundary overhead, preferred for high-frequency/core plugins) and **Wasm/WIT `v0.2`** (`pumpkin-plugin-api` / `pumpkin-plugin-wit`). Interface names may differ from Paper/Bukkit as long as equivalent capabilities exist.
- **Preserve concurrency & performance advantages.** Keep Tokio for networking/disk I/O/async plugin dispatch, Rayon `simulation_pool` for synchronous world/entity ticks, Rayon `compute_pool` for background CPU work, and parallel entity islands. Player movement is deliberately client-authoritative.

## Workspace Layout

- `crates/pumpkin` — Server binary wiring everything together.
- `crates/pumpkin-core` — Core server, gameplay, blocks, redstone, entities, AI, commands, and plugin manager.
- `crates/pumpkin-world` — Chunks, generation, lighting, saving, and scheduled tick ordering.
- `crates/pumpkin-protocol` — Java/Bedrock packets and codecs.
- `crates/pumpkin-config` — TOML configuration (`#![deny(missing_docs)]`, `#![deny(clippy::unwrap_used)]`).
- `crates/pumpkin-data` — Generated vanilla data from `assets/` (never edit `src/generated/` by hand).
- `crates/pumpkin-scheduler` — Task scheduler infrastructure.
- `crates/pumpkin-plugin-wit`, `crates/pumpkin-plugin-api`, `crates/pumpkin-plugin-utils`, `crates/pumpkin-plugin-runtime` — Public plugin SDK/WIT crates.
- `crates/pumpkin-wasm-host` — Wasm component plugin host.
- `tools/pumpkin-codegen` — Code generator for `pumpkin-data` and WIT/packet mappings.

### Sub-directory guides

Read the matching guide before editing inside that directory:

- `crates/pumpkin-plugin-wit/AGENTS.md` — WIT method chaining rules.
- `crates/pumpkin-protocol/AGENTS.md` — Packet flow and validation.
- `crates/pumpkin-world/AGENTS.md` — Chunk tickets, worldgen, and benchmarks.
- `tools/pumpkin-codegen/AGENTS.md` — Codegen and regenerating outputs.
- `tools/pumpkin-headless-client-bot/AGENTS.md` — When to use the headless client vs GameTests.

## Skills

Read `.agents/skills/pumpkin-contributing/SKILL.md` before coding changes, plus any relevant domain skill:

- `.agents/skills/pumpkin-contributing/SKILL.md` — Vanilla parity rules, Pumpkin API pitfalls, shared code, data extraction, and entity islands.
- `.agents/skills/paper-plugin-migration/SKILL.md` — Dual-track Native + WIT/Wasm workflow, zero-overhead event fast-path rules, and Paper-to-Pumpkin capability mapping.
- `.agents/skills/pumpkin-block-parity/SKILL.md` — Block placement, survival, shape/neighbour updates, redstone, block entities, drops.
- `.agents/skills/pumpkin-item-parity/SKILL.md` — Item use, data components, hands, durability, dispensers, projectiles.
- `.agents/skills/pumpkin-mob-parity/SKILL.md` — Mob parity workflow, Brain/Goal AI, mounts, entity islands.

## Performance & Safety Redlines

- **Never block Tokio workers.** Put CPU-heavy work on Rayon. Never hold sync locks or `DashMap` guards across `.await` or packet sends (`PacketSentEvent` can re-enter plugins synchronously).
- **Zero-overhead hot events.** Before constructing an event or cloning `Arc<World>` inside a tick/redstone/physics/packet/entity hot path, check `plugin_manager.has_hot_event(...)` (single relaxed atomic read) and dispatch via `fire_blocking_lazy`. Register new high-frequency flags in `HotEvent` inside `crates/pumpkin-core/src/plugin/mod.rs`.
- **Respect entity islands.** Implement `Goal::tick_reach` conservatively without consuming randomness or mutating state; only set `Mob::has_audited_tick()` after auditing against `MobEntity::audited_reach`.
- **License boundary.** Server crates are **GPL-3.0**. `pumpkin-plugin-api`, `pumpkin-plugin-wit`, and `pumpkin-plugin-utils` are **MIT OR Apache-2.0**. Never copy server code into those permissive crates.
- **No hand-edited generated files.** Regenerate with `cargo run --locked -p pumpkin-codegen` (or `-- wit` for WIT/packet mappings). Revert unrelated generated churn.
- **Do not add speculative abstractions or dead config toggles.** Only add a `ParityConfig` flag when it gates a concrete behavior in code.

## Where Things Get Wired Up

Paths are under `crates/pumpkin-core/src/`:

| Adding | Example | Register in |
| :--- | :--- | :--- |
| Block behaviour | `block/blocks/dirt_path.rs` | `block/blocks/mod.rs`, `block/registry.rs` |
| Block entity | `block/entities/campfire.rs` | `block_entity_from_nbt()` in `block/entities/mod.rs` |
| Item behaviour | `item/items/bucket.rs` | `default_registry()` in `item/items/mod.rs` |
| Mob | `entity/mob/bat.rs` | `from_type()` in `entity/type.rs`, `world/spawner/natural_spawner.rs` |
| AI goal | `entity/ai/goal/melee_attack.rs` | `add_goal` / `add_target_goal` on `MobEntity` |
| Command | `command/commands/time.rs` | `default_dispatcher()` in `command/commands/mod.rs` |

Note: `BlockBehaviour`, `ItemBehaviour`, and `Goal` methods are synchronous. `write_internal()` on block entities already writes `id`, `x`, `y`, `z`.

## Code Quality & Lints

- Workspace Clippy denies `unwrap_used`, `expect_used`, `panic`, `todo`, `unreachable`, `unimplemented`, `print_stdout`, `print_stderr`. Use `tracing` for logging and handle `Result`/`Option` properly (local `#[expect(..., reason = "...")]` only when justified).
- Check `git status` and avoid disturbing unrelated changes.
- Verify observable behavior against decompiled vanilla `26.4.1` source rather than memory or wikis; explicitly state any part that could not be checked against vanilla source.
- Write focused regression tests for codecs, ordering, scheduling, off-by-one boundaries, event cancellation/overrides, and bug repros. Do not write trivial getter/setter/constant tests.

## Verification Commands

Run on affected crates (from `PumpkinPreserve/` or with `--manifest-path`):

```powershell
cargo fmt --check
cargo clippy -p <crate> --all-targets --all-features
cargo nextest run -p <crate> --no-tests=pass
```

When modifying WIT/plugin definitions:

```powershell
cargo run --locked -p pumpkin-codegen -- wit
```

When modifying gameplay covered by GameTests, verify with `--verify` (four rotations) per [INTEGRATION_TESTING.md](INTEGRATION_TESTING.md). For hot-path or redstone event changes, record before/after MSPT and memory on the same scenario.
