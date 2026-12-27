<div align="center">

# PumpkinPreserve

[![Repository](https://img.shields.io/badge/GitHub-fuiLz%2FPumpkinPreserve-181717?logo=github)](https://github.com/fuiLz/PumpkinPreserve)
[![Upstream](https://img.shields.io/badge/Fork%20of-Pumpkin--MC%2FPumpkin-orange?logo=github)](https://github.com/Pumpkin-MC/Pumpkin)
[![Minecraft](https://img.shields.io/badge/Minecraft%20Java-26.4.1-5B8731)](https://github.com/fuiLz/PumpkinPreserve)
[![License: GPLv3](https://img.shields.io/badge/License-GPLv3-yellow.svg)](https://opensource.org/licenses/gpl-3-0)

[Repository](https://github.com/fuiLz/PumpkinPreserve) • [Upstream Pumpkin](https://github.com/Pumpkin-MC/Pumpkin) • [Upstream Docs](https://docs.pumpkinmc.org/) • [Upstream Matrix](https://matrix.to/#/#pumpkin:pumpkinmc.org) • [Upstream Discord](https://discord.gg/wT8XjrjKkf)

</div>

**PumpkinPreserve** is a fork of [Pumpkin](https://github.com/Pumpkin-MC/Pumpkin), a fast, multi-threaded Minecraft server written entirely in Rust. This fork focuses on **Java Edition `26.4.1` vanilla parity** (especially redstone and core gameplay mechanics), a **zero-overhead plugin event fast-path**, and **functional Paper/Bukkit plugin portability** without sacrificing Rust's performance advantages.

<div align="center">

![Pumpkin Chunk Loading](./assets/pumpkin-chunk-loading.webp)

</div>

> [!IMPORTANT]
> Pumpkin and PumpkinPreserve are under active development. Neither full vanilla Java `26.4.1` parity nor complete Paper event coverage is finished yet. See [docs/paper-api-matrix.md](docs/paper-api-matrix.md) and [docs/plugin-api-audit.md](docs/plugin-api-audit.md) for current coverage and open gaps.

## Quick Start

### 1. Linux One-Line Install & Management

Run the following command in your Linux server terminal and follow the interactive prompts to automatically download, verify, configure, and enable PumpkinPreserve as a systemd service:

```bash
curl -fsSL https://raw.githubusercontent.com/fuiLz/PumpkinPreserve/master/scripts/install.sh | bash
```

If GitHub access is slow on your server, pass `--mirror` (or set the `GITHUB_MIRROR` environment variable) to use a download mirror prefix, for example:

```bash
curl -fsSL https://gh-proxy.com/https://raw.githubusercontent.com/fuiLz/PumpkinPreserve/master/scripts/install.sh | bash -s -- --mirror https://gh-proxy.com
```

Once installed, you can manage the server with `pumpkin-ctl` (default install directory: `/opt/pumpkin`, config file: `/opt/pumpkin/pumpkin.toml`):

```bash
pumpkin-ctl status      # Check service status
pumpkin-ctl logs        # Stream live server logs (press Ctrl+C to exit)
pumpkin-ctl start       # Start the server
pumpkin-ctl stop        # Gracefully stop the server
pumpkin-ctl restart     # Restart the server
pumpkin-ctl panel-info  # Show the Web Panel URL, token, and SSH tunnel command
pumpkin-ctl update      # Download the latest release, replace the binary atomically, and restart
pumpkin-ctl uninstall   # Uninstall the service (with an option to keep worlds and config)
```

> [!TIP]
> The Linux installer automatically detects your CPU architecture and downloads the best binary: modern CPUs with AVX2/x86-64-v3 support get `pumpkin-X64-v3-Linux`, older x86_64 CPUs get `pumpkin-X64-Linux`, and ARM64 servers get `pumpkin-ARM64-Linux`.

### 2. Windows 3-Step Setup

1. Download `pumpkin-X64-Windows.exe` from [GitHub Releases](https://github.com/fuiLz/PumpkinPreserve/releases/latest).
2. Create a new **empty folder**, place `pumpkin-X64-Windows.exe` inside it, and **double-click** to run. When prompted on first launch whether to enable the built-in Web Management Panel, press **`Y`** and hit Enter.
3. Open `http://127.0.0.1:25590` in your browser and paste the **Token** printed in the console to access server status, live console, and configuration.

### 3. Accessing the Web Panel on a Remote Linux Server (SSH Tunnel)

By default, the built-in Web Panel **only listens on `127.0.0.1` (localhost)** and is not exposed to the public internet. This keeps the panel hidden from port scanners and brute-force attacks.

To open the remote server's panel in your local browser, run the following command in your **local computer's** terminal (Windows PowerShell/CMD, macOS, or Linux), replacing the port, username, and server IP with your own:

```bash
ssh -L 25590:127.0.0.1:25590 <username>@<your-server-ip>
```

Keep that terminal window open after logging in, then open `http://127.0.0.1:25590` in your browser and paste your token (run `pumpkin-ctl panel-info` on the server at any time if you need to look it up again).

### 4. Web Panel Settings & Standalone vs. Proxy Sub-Server Advice

The Web Panel is configured under the `[panel]` section of `pumpkin.toml`:

```toml
[panel]
enabled = true
address = "127.0.0.1:25590"
token = "your-random-token"
```

- **Standalone Server (recommended for beginners)**: `[panel]` is enabled by default and works out of the box locally or over an SSH tunnel.
- **Proxy Sub-Server (Velocity / BungeeCord backend)**: The panel is not hard-disabled, but running a separate embedded panel on every backend sub-server is generally **not recommended** (most proxy networks manage backends centrally). Choosing "subserver" mode in the installer automatically disables the panel and enables proxy forwarding.

If you use **Velocity** as your frontend proxy, a minimal sub-server `pumpkin.toml` setup looks like this:

```toml
[networking.java]
online_mode = false
encryption = false

[networking.proxy]
enabled = true

[networking.proxy.velocity]
enabled = true
secret = "paste-your-velocity-forwarding-secret-here"
```

### 5. Beginner's Guide: 4 Key Configuration Options

All of these options live in `pumpkin.toml` inside your server directory and can also be selected interactively during installation:

1. **Tick Execution Order — `strict_serial_tick_order` (under `[parity]`, default: `true`)**
   - `true` (default): **Run strictly in order** — random ticks and block entities execute serially in vanilla order for maximum redstone and technical-Minecraft stability, at the cost of higher single-core CPU usage on large/farm-heavy servers.
   - `false`: **Run in parallel across cores** — better throughput on large servers, though extremely order-sensitive contraptions may occasionally vary.
2. **Cross-Server Transfers — `accepts_transfers` (root config key, default: `false`)**
   - `false` (default): Safer for normal standalone servers; rejects incoming server-transfer packets.
   - `true`: Allows other Minecraft servers to transfer players directly to this server (enable only for multi-server networks/lobbies).
3. **Entity Knockback Safety Radius — `knockback_reach` (under `[world.entity_islands]`, default: `4.0`)**
   - Controls the block radius used to group nearby entities into the same parallel simulation island. Too small a value can cause ordering glitches with high-speed knockback interactions.
   - Keep `4.0` for standard survival to save resources; raise it to **`16.0`** or higher if you build **TNT cannons or long-range knockback machines**.
4. **Safer Out-of-the-Box Defaults**
   - **Bedrock & Telemetry disabled by default**: This fork focuses on Java Edition parity, so Bedrock listening and anonymous telemetry are off by default; you can enable either under `[networking.bedrock]` or `[telemetry]` in `pumpkin.toml`.
   - **Non-destructive `Pump` chunk format**: When using the `Pump` format, original vanilla `.mca`/`.mcc` region files are preserved by default (`remove_source = false`) to protect your saves. To explicitly batch-convert a world format, run `./pumpkin --convert-world pump` (or `anvil` / `linear`).

## Fork Overview & Goals

- **Java Edition `26.4.1` Parity**: Prioritize observable vanilla redstone and core gameplay mechanics (timing, ordering, quasi-connectivity/BUD behavior, pistons, and moving blocks) while excluding crash-level update suppression and unintended duping exploits. Bedrock support is kept compiling/non-regressing rather than targeted for parity work.
- **Zero-Overhead Plugin Event Architecture**: Keep hot tick, redstone, physics, packet, and entity paths free of unnecessary allocations or `Arc<World>` clones when no plugin is subscribed to an event.
- **Functional Paper Plugin Portability**: Track capability-equivalent APIs for Paper/Bukkit plugins (API names may differ) across both Native Rust plugins and Wasm/WIT `v0.2` plugins, as outlined in [docs/paper-api-matrix.md](docs/paper-api-matrix.md).
- **Performance & Concurrency**: Preserve upstream Pumpkin's Tokio networking/I/O runtime, Rayon `simulation_pool` and `compute_pool`, parallel entity islands, and client-authoritative player movement.

## Key Additions in PumpkinPreserve

### Zero-Overhead `HotEvent` Bitmask & Lazy Dispatch

High-frequency events are tracked in an atomic bitmask (`HotEvent` in [crates/pumpkin-core/src/plugin/mod.rs](crates/pumpkin-core/src/plugin/mod.rs)). Hot call sites check `plugin_manager.has_hot_event(...)` (an `Ordering::Acquire` atomic load) and dispatch through `PluginManager::fire_blocking_lazy`:

- When no plugin listens to a guarded event, no payload is constructed and no `Arc<World>` clone or handler snapshot lookup occurs.
- When at least one listener is registered, the payload is constructed lazily inside `fire_blocking_lazy` and dispatched synchronously with priority ordering.

### `[parity]` Configuration (`ParityConfig`)

Technical-Minecraft and event-overhead trade-offs are configured under the root `[parity]` section of `pumpkin.toml` (defined in [crates/pumpkin-config/src/parity.rs](crates/pumpkin-config/src/parity.rs)):

```toml
[parity]
redstone_fire_wire_events = true
```

| Key | Default | Description |
| :--- | :--- | :--- |
| `redstone_fire_wire_events` | `true` | Controls whether `redstone_wire` fires per-block `BlockRedstoneEvent` callbacks when at least one plugin listens. Has zero cost when no listener subscribes; set to `false` to avoid slowing down large redstone dust arrays while keeping events enabled for other redstone components. |

### Dual-Track Plugin Ecosystem

PumpkinPreserve supports two plugin tracks so high-frequency plugins avoid boundary overhead while general plugins can run sandboxed:

- **Native Rust API** (`PLUGIN_API_VERSION = 17` in [crates/pumpkin-core/src/plugin/mod.rs](crates/pumpkin-core/src/plugin/mod.rs)): Recommended for anti-cheat, region/claim protection, packet filters, and high-frequency redstone/physics hooks.
- **Wasm/WIT `v0.2` SDK** (`pumpkin-plugin-api`, `pumpkin-plugin-wit`, `pumpkin-wasm-host`): Well-suited for commands, GUIs, moderation workflows, quests, and lower-frequency gameplay plugins.

> [!WARNING]
> **Upstream Native Plugin Incompatibility:** Due to plugin API version (`PLUGIN_API_VERSION`) and interface changes, PumpkinPreserve is **not** compatible with native plugins built for upstream Pumpkin. Native Rust plugins must be recompiled against PumpkinPreserve.

See [docs/paper-api-matrix.md](docs/paper-api-matrix.md) for capability status and [docs/plugin-api-audit.md](docs/plugin-api-audit.md) (generated by [tools/audit-plugin-events.ps1](tools/audit-plugin-events.ps1)) for live event coverage, including events that are currently defined but not yet fired.

### Redstone Event Coverage

`BlockRedstoneEvent` is gated by `HotEvent::BlockRedstone` and wired through the shared helpers `fire_block_redstone_event` and `fire_block_redstone_current_event` in [crates/pumpkin-core/src/block/blocks/redstone/mod.rs](crates/pumpkin-core/src/block/blocks/redstone/mod.rs). Call sites span redstone components including wire (controlled by `redstone_fire_wire_events`), repeaters, comparators, torches, observers, copper bulbs, lamps, levers, buttons, pressure plates, daylight detectors, target blocks, tripwire hooks, sculk sensors, dispensers, droppers, and crafters. Each caller honors both `cancelled` and analog `new_current` overrides clamped to `0..=15`.

## Building, Running & Testing

### Prerequisites

- **Rust**: `stable` toolchain with **edition 2024** support (minimum supported Rust version `1.97`, see [Cargo.toml](Cargo.toml) and [rust-toolchain.toml](rust-toolchain.toml)).

### Build

The default `[profile.release]` enables fat LTO (`lto = true`). To match CI release builds (`.github/workflows/release.yml` and `.github/workflows/nightly.yml`) for faster link times, set `CARGO_PROFILE_RELEASE_LTO=thin`:

```sh
# Standard release build (fat LTO)
cargo build --release --bin pumpkin

# CI-matching release build (thin LTO)
CARGO_PROFILE_RELEASE_LTO=thin cargo build --release --bin pumpkin
```

On Windows PowerShell:

```powershell
$env:CARGO_PROFILE_RELEASE_LTO = "thin"
cargo build --release --bin pumpkin
```

### Run

```sh
cargo run --release --bin pumpkin
```

### Testing & Audits

Run the built-in redstone GameTests (see [INTEGRATION_TESTING.md](INTEGRATION_TESTING.md) for selector syntax and creating new tests):

```sh
cargo run --bin pumpkin -- --tests "pumpkin:redstone_*"
```

Regenerate the plugin event coverage report ([docs/plugin-api-audit.md](docs/plugin-api-audit.md)) on Windows PowerShell:

```powershell
.\tools\audit-plugin-events.ps1
```

## Documentation

- [AGENTS.md](AGENTS.md) — Repository layout, fork goals, performance/safety redlines, and lint/verification commands.
- [docs/paper-api-matrix.md](docs/paper-api-matrix.md) — Paper-to-Pumpkin functional capability matrix and known gaps.
- [docs/plugin-api-audit.md](docs/plugin-api-audit.md) — Auto-generated audit of defined, fired, Wasm-mapped, and `HotEvent`-guarded events.
- [.agents/skills/paper-plugin-migration/SKILL.md](.agents/skills/paper-plugin-migration/SKILL.md) — Dual-track Native + Wasm/WIT plugin migration workflow and hot-event rules.
- [INTEGRATION_TESTING.md](INTEGRATION_TESTING.md) — Guide to creating and running GameTests.
- [CONTRIBUTING.md](CONTRIBUTING.md) — Contribution guidelines.

## Inherited Pumpkin Features

PumpkinPreserve builds on upstream Pumpkin's core capabilities:

- **Networking & Protocol**: Java Edition (`26.4.1`), Bedrock Edition (W.I.P., non-parity in this fork), encryption, packet compression, server status/ping, Query, and [Minecraft Server Management Protocol (MSMP)](https://minecraft.wiki/w/Minecraft_Server_Management_Protocol).
- **World & Gameplay**: World loading/saving, chunk loading/saving (Vanilla, Linear, Pump), chunk generation, lighting, world borders, world time, liquid physics, redstone, scoreboards, bossbars, tab-list, entities, AI, and villagers (W.I.P.).
- **Player & Server**: Skins, movement, animations, inventories, off-hand, experience, hunger, eating, advancements (W.I.P.), chat, commands, permissions, particles, and translations.
- **Proxies**: [BungeeCord](https://github.com/SpigotMC/BungeeCord), [BungeeGuard](https://github.com/lucko/BungeeGuard), and [Velocity](https://github.com/PaperMC/Velocity).

## License & Attribution

- **Upstream Attribution**: PumpkinPreserve is a fork of [Pumpkin](https://github.com/Pumpkin-MC/Pumpkin) by the Pumpkin-MC contributors.
- **Server Crates**: Licensed under the [GNU General Public License v3.0 (GPLv3)](LICENSE).
- **Plugin SDK Crates (`pumpkin-plugin-api`, `pumpkin-plugin-wit`, and `pumpkin-plugin-utils`)**: Dual-licensed under MIT OR Apache-2.0 for maximum flexibility when writing plugins. See [crates/pumpkin-plugin-api/LICENSE-MIT](crates/pumpkin-plugin-api/LICENSE-MIT), [crates/pumpkin-plugin-api/LICENSE-APACHE](crates/pumpkin-plugin-api/LICENSE-APACHE), [crates/pumpkin-plugin-wit/LICENSE-MIT](crates/pumpkin-plugin-wit/LICENSE-MIT), [crates/pumpkin-plugin-wit/LICENSE-APACHE](crates/pumpkin-plugin-wit/LICENSE-APACHE), and [crates/pumpkin-plugin-utils/Cargo.toml](crates/pumpkin-plugin-utils/Cargo.toml).
- **Third-Party Assets & Data**: Bedrock mappings, protocol conversion data, and Minecraft assets are subject to their respective licenses and attribution terms. See [assets/NOTICE.md](assets/NOTICE.md) for full details.
