use std::{
    io::{IsTerminal, Write},
    process::exit,
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use pumpkin::{DedicatedServerOptions, UpdateCliOptions};
use pumpkin_config::{LoadConfiguration, PanelConfig, PumpkinConfig};
use pumpkin_core::{
    PumpkinServer, RESTART_EXIT_CODE, RESTART_REQUESTED, SERVER_EXIT_CODE, data::VanillaData,
    plugin::loader::PluginLoader,
    updater::{
        UpdaterError, apply_staged_update, check_latest_release, has_staged_update,
        stage_release_update,
    },
};
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_panel::{PanelServer, logs::LogBuffer};
use pumpkin_util::text::{TextComponent, color::NamedColor};
use pumpkin_wasm_host::WasmPluginLoader;
use pumpkin_world::{CURRENT_BEDROCK_MC_PROTOCOL, CURRENT_BEDROCK_MC_VERSION};
use tracing::{debug, info, warn};

use crate::banner;

pub const CARGO_PKG_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const DEVELOPMENT_NOTICE: &str = "Pumpkin is currently under heavy development!";
pub const ISSUES_URL: &str = "https://github.com/Pumpkin-MC/Pumpkin/issues";
pub const DISCORD_URL: &str = "https://discord.gg/wT8XjrjKkf";
pub const DONATE_URL: &str = "https://pumpkinmc.org/donate/";

#[allow(clippy::too_many_lines)]
pub async fn run(options: DedicatedServerOptions) {
    let time = Instant::now();

    if let Some(prev_pid) = options.wait_pid {
        wait_for_previous_process(prev_pid).await;
    }

    let exec_dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));

    let mut config = PumpkinConfig::load(&exec_dir);

    if options.init_settings {
        exit(0);
    }

    // Apply any staged self-update before opening worlds or starting listeners.
    if config.advanced.updater.auto_apply_on_restart
        && let Ok(current_exe) = std::env::current_exe()
        && has_staged_update(&current_exe)
    {
        match apply_staged_update(&current_exe) {
            Ok(Some(applied)) => {
                report_pre_logger_info(&format!(
                    "Applied staged PumpkinPreserve update {} (backup saved to {}). Restarting...",
                    applied.version,
                    applied.backup_path.display()
                ));
                if std::env::var_os("INVOCATION_ID").is_some() {
                    exit(RESTART_EXIT_CODE);
                }
                spawn_self_restart(Some(&applied.executable_path));
                exit(0);
            }
            Ok(None) => {}
            Err(err) => {
                report_pre_logger_error(&format!(
                    "Failed to apply staged update (continuing with current binary): {err}"
                ));
            }
        }
    }

    // Apply any staged backup restore before worlds are opened.
    let pending_restore_err =
        pumpkin_panel::backup::apply_pending_restore(&exec_dir, &config.advanced.panel.backup_dir)
            .err();
    if let Some(err) = &pending_restore_err {
        report_pre_logger_error(&format!("Failed to apply pending backup restore: {err}"));
    }

    let is_interactive =
        !options.yes && std::io::stdin().is_terminal() && std::io::stdout().is_terminal();

    // First-run / explicit `--setup` interactive wizard for the optional embedded management panel.
    if options.convert_world.is_none() {
        if options.yes {
            if !config.advanced.panel.prompted {
                config.advanced.panel.prompted = true;
                config.advanced.panel.enabled = !config.advanced.networking.proxy.enabled;
                if config.advanced.panel.enabled && config.advanced.panel.token.is_empty() {
                    config.advanced.panel.token = PanelConfig::generate_token();
                }
                let _ = persist_panel_settings(&exec_dir, &config.advanced.panel);
            }
        } else if is_interactive && (options.setup || !config.advanced.panel.prompted) {
            run_first_time_panel_wizard(&exec_dir, &mut config);
        }
    }

    if options.setup {
        report_pre_logger_info("Setup complete. Configuration saved to pumpkin.toml.");
        exit(0);
    }

    if config.advanced.panel.enabled && config.advanced.panel.token.is_empty() {
        config.advanced.panel.token = PanelConfig::generate_token();
        let _ = persist_panel_settings(&exec_dir, &config.advanced.panel);
    }

    let vanilla_data = VanillaData::load();

    let panel_log_buffer = if config.advanced.panel.enabled {
        let buf = LogBuffer::new(config.advanced.panel.log_buffer_lines);
        pumpkin_core::init_logger_with_tap(&config.advanced, Some(buf.as_log_tap()));
        Some(buf)
    } else {
        pumpkin_core::init_logger(&config.advanced);
        None
    };

    if let Some(err) = pending_restore_err {
        tracing::error!("Failed to apply pending backup restore: {err}");
    }

    if config.advanced.panel.enabled && config.advanced.networking.proxy.enabled {
        warn!(
            "Embedded management panel is enabled while networking.proxy.enabled = true (sub-server mode). This is allowed but not recommended for sub-servers."
        );
    }

    if let Some(target_arg) = options.convert_world {
        let anvil_default = match &config.advanced.world.chunk {
            pumpkin_config::chunk::ChunkConfig::Anvil(cfg) => cfg.clone(),
            _ => pumpkin_config::chunk::AnvilChunkConfig::default(),
        };
        let Some(target_config) =
            pumpkin_world::chunk::io::converter::parse_chunk_config(&target_arg, anvil_default)
        else {
            tracing::error!(
                "Unknown chunk format '{target_arg}'. Expected 'pump', 'anvil', or 'linear'."
            );
            exit(1);
        };
        let target_format =
            pumpkin_world::chunk::io::converter::RegionFormat::from_config(&target_config);
        let world_dir = exec_dir.join(config.basic.get_world_path());
        info!(
            "Converting world at {} to {} format...",
            world_dir.display(),
            target_format.name()
        );
        match pumpkin_world::chunk::io::converter::convert_world(&world_dir, &target_config, true) {
            Ok(stats) => {
                info!(
                    "Converted {} region(s) ({} chunk(s)) to {} format in {}ms",
                    stats.regions_converted,
                    stats.chunks_converted,
                    target_format.name(),
                    time.elapsed().as_millis()
                );
                exit(0);
            }
            Err(err) => {
                tracing::error!("World conversion failed: {err}");
                exit(1);
            }
        }
    }

    let banner_shown = banner::try_print(&config.advanced.logging);

    info!(
        "{}",
        TextComponent::text(format!(
            "Starting {} {} Java Minecraft (Protocol {}) | {} Bedrock (Protocol {})",
            TextComponent::text("Pumpkin")
                .color_named(NamedColor::Gold)
                .to_pretty_console(),
            TextComponent::text(CARGO_PKG_VERSION.to_string())
                .color_named(NamedColor::Green)
                .to_pretty_console(),
            TextComponent::text(CURRENT_MC_VERSION.protocol_version().to_string())
                .color_named(NamedColor::DarkBlue)
                .to_pretty_console(),
            TextComponent::text(CURRENT_BEDROCK_MC_VERSION)
                .color_named(NamedColor::Gold)
                .to_pretty_console(),
            TextComponent::text(CURRENT_BEDROCK_MC_PROTOCOL.to_string())
                .color_named(NamedColor::DarkBlue)
                .to_pretty_console()
        ))
        .to_pretty_console(),
    );

    debug!(
        "Build info: FAMILY: \"{}\", OS: \"{}\", ARCH: \"{}\", BUILD: \"{}\"",
        std::env::consts::FAMILY,
        std::env::consts::OS,
        std::env::consts::ARCH,
        if cfg!(debug_assertions) {
            "Debug"
        } else {
            "Release"
        }
    );
    if cfg!(debug_assertions) {
        warn!(
            "Pumpkin is running an unoptimized debug build. Do not use this build for performance testing; run `cargo run --release` or use a release binary."
        );
    }
    if !banner_shown {
        print_support_links_and_warning();
    }

    let world_dir = exec_dir.join(config.basic.get_world_path());
    if options.force_upgrade {
        let anvil_cfg = match &config.advanced.world.chunk {
            pumpkin_config::chunk::ChunkConfig::Anvil(cfg) => cfg.clone(),
            _ => pumpkin_config::chunk::AnvilChunkConfig::default(),
        };
        let upgrade_dir = world_dir.clone();
        info!("Forcing world upgrade for {}...", upgrade_dir.display());
        let upgrade_started = Instant::now();
        match tokio::task::spawn_blocking(move || {
            pumpkin_world::chunk::io::converter::force_upgrade_world(&upgrade_dir, &anvil_cfg)
        })
        .await
        {
            Ok(Ok(stats)) => {
                info!(
                    "Force-upgraded {} chunk(s) across {} region(s) in {}ms",
                    stats.chunks_converted,
                    stats.regions_converted,
                    upgrade_started.elapsed().as_millis()
                );
            }
            Ok(Err(err)) => {
                tracing::error!("World force-upgrade failed: {err}");
                exit(1);
            }
            Err(err) => {
                tracing::error!("World force-upgrade task panicked: {err}");
                exit(1);
            }
        }
    } else {
        match tokio::task::spawn_blocking(move || {
            pumpkin_world::chunk::io::converter::upgrade_pump_world(&world_dir)
        })
        .await
        {
            Ok(Ok(stats)) if stats.chunks_converted > 0 => {
                info!(
                    "Upgraded {} legacy .pump chunk(s) across {} region(s) to PUMP 1.1",
                    stats.chunks_converted, stats.regions_converted
                );
            }
            Ok(Ok(_)) => {}
            Ok(Err(err)) => {
                tracing::error!("Failed to upgrade legacy .pump chunks: {err}");
                exit(1);
            }
            Err(err) => {
                tracing::error!("Legacy .pump upgrade task panicked: {err}");
                exit(1);
            }
        }
    }

    let wasm_loader = Arc::new(WasmPluginLoader::new(
        config.advanced.plugins.verify_signatures,
    ));
    let native_wit_loader = Arc::new(wasm_loader.native_wit_loader());
    let plugin_loaders: Vec<Arc<dyn PluginLoader>> = vec![wasm_loader, native_wit_loader];

    let panel_cfg = config.advanced.panel.clone();
    let auto_apply_on_restart = config.advanced.updater.auto_apply_on_restart;
    let pumpkin_server = PumpkinServer::new(
        config.basic,
        config.advanced,
        config.telemetry,
        vanilla_data,
        plugin_loaders,
        true,
    )
    .await
    .unwrap_or_else(|error| {
        tracing::error!("{error}");
        exit(1);
    });
    let plugin_wait_time = pumpkin_server.init_plugins().await;

    let time_elapsed = time.elapsed().saturating_sub(plugin_wait_time);

    info!(
        "Started server; took {}",
        TextComponent::text(format!("{}ms", time_elapsed.as_millis()))
            .color_named(NamedColor::Gold)
            .to_pretty_console()
    );
    let advanced_config = &pumpkin_server.server.advanced_config;
    let java_enabled = advanced_config.networking.java.enabled;
    let bedrock_enabled = advanced_config.networking.bedrock.enabled
        && advanced_config.networking.bedrock.nethernet.enabled;
    info!(
        "Server is now running. Connect using port: {}{}{}",
        if java_enabled {
            format!(
                "{} {}",
                TextComponent::text("Java Edition:")
                    .color_named(NamedColor::Yellow)
                    .to_pretty_console(),
                TextComponent::text(format!("{}", advanced_config.networking.java.address))
                    .color_named(NamedColor::DarkBlue)
                    .to_pretty_console()
            )
        } else {
            TextComponent::text(String::new()).to_pretty_console()
        },
        if java_enabled && bedrock_enabled {
            " | " // Separator if both are enabled
        } else {
            ""
        },
        if bedrock_enabled {
            format!(
                "{} {}",
                TextComponent::text("Bedrock Edition:")
                    .color_named(NamedColor::Gold)
                    .to_pretty_console(),
                TextComponent::text(format!(
                    "{}",
                    advanced_config.networking.bedrock.nethernet.address
                ))
                .color_named(NamedColor::DarkBlue)
                .to_pretty_console()
            )
        } else {
            TextComponent::text(String::new()).to_pretty_console()
        }
    );

    if let Some(log_buf) = panel_log_buffer {
        let addr = panel_cfg.effective_address();
        let port = addr.port();
        info!("============================================================");
        info!("  Embedded management panel started: http://{addr}");
        if panel_cfg.password_hash.is_empty() {
            info!("  Login token: {}", panel_cfg.token);
        } else {
            info!("  Login: use your custom password or the token in pumpkin.toml");
        }
        info!("  Remote SSH tunnel: ssh -L {port}:127.0.0.1:{port} <user>@<server-ip>");
        info!("============================================================");

        let panel_server = Arc::clone(&pumpkin_server.server);
        let panel_root = exec_dir.clone();
        tokio::spawn(async move {
            PanelServer::run(panel_server, panel_root, panel_cfg, log_buf).await;
        });
    }

    pumpkin_server.start().await;

    info!(
        "{}",
        TextComponent::text("The server has stopped.")
            .color_named(NamedColor::Red)
            .to_pretty_console()
    );

    if RESTART_REQUESTED.load(Ordering::Acquire) {
        let mut restart_exe_override = None;
        if auto_apply_on_restart
            && let Ok(current_exe) = std::env::current_exe()
            && has_staged_update(&current_exe)
        {
            match apply_staged_update(&current_exe) {
                Ok(Some(applied)) => {
                    info!(
                        "Applied staged update {} (previous binary backed up to {})",
                        applied.version,
                        applied.backup_path.display()
                    );
                    restart_exe_override = Some(applied.executable_path);
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::error!("Failed to apply staged update during restart: {err}");
                }
            }
        }
        if std::env::var_os("INVOCATION_ID").is_some() {
            exit(RESTART_EXIT_CODE);
        }
        spawn_self_restart(restart_exe_override.as_deref());
        exit(0);
    }

    exit(SERVER_EXIT_CODE.load(Ordering::Acquire));
}

async fn wait_for_previous_process(prev_pid: u32) {
    if prev_pid == 0 || prev_pid == std::process::id() {
        return;
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    let poll_interval = Duration::from_millis(150);

    while Instant::now() < deadline && is_process_alive(prev_pid) {
        tokio::time::sleep(poll_interval).await;
    }

    tokio::time::sleep(Duration::from_millis(250)).await;
}

fn is_process_alive(pid: u32) -> bool {
    #[cfg(target_os = "windows")]
    {
        let Ok(output) = std::process::Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .output()
        else {
            return false;
        };
        if !output.status.success() {
            return false;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let needle = format!(",\"{pid}\",");
        stdout.contains(&needle)
    }

    #[cfg(target_os = "linux")]
    {
        std::path::Path::new(&format!("/proc/{pid}")).exists()
    }

    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }
}

#[expect(
    clippy::print_stderr,
    reason = "pending backup restore and updater run before logger initialization"
)]
fn report_pre_logger_error(message: &str) {
    eprintln!("{message}");
}

#[expect(
    clippy::print_stdout,
    reason = "pre-logger startup setup and updater messages run before logger initialization"
)]
fn report_pre_logger_info(message: &str) {
    println!("{message}");
}

#[expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "standalone CLI command writes user-facing output directly"
)]
pub async fn run_check_update_cli(options: UpdateCliOptions) -> i32 {
    let exec_dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let mut updater_cfg = PumpkinConfig::load(&exec_dir).advanced.updater;
    if let Some(repo) = options.repo {
        updater_cfg.repo = repo;
    }
    if let Some(mirror) = options.mirror {
        updater_cfg.mirror = mirror;
    }

    println!(
        "Checking {} for updates (current: {CARGO_PKG_VERSION})...",
        updater_cfg.effective_repo()
    );

    match check_latest_release(&updater_cfg, CARGO_PKG_VERSION).await {
        Ok(Some(release)) => {
            println!("Update available: {}", release.tag_name);
            println!("Release URL     : {}", release.html_url);
            if let Some(body) = release.body.as_deref() {
                let preview: Vec<&str> = body
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .take(5)
                    .collect();
                if !preview.is_empty() {
                    println!("Release notes   :");
                    for line in preview {
                        println!("  {line}");
                    }
                }
            }
            println!("Run `pumpkin update` to download and apply this release.");
            0
        }
        Ok(None) => {
            println!("PumpkinPreserve is already up to date ({CARGO_PKG_VERSION}).");
            0
        }
        Err(err) => {
            eprintln!("Failed to check for updates: {err}");
            1
        }
    }
}

#[expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "standalone CLI command writes user-facing output directly"
)]
pub async fn run_update_cli(options: UpdateCliOptions) -> i32 {
    let exec_dir = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let mut updater_cfg = PumpkinConfig::load(&exec_dir).advanced.updater;
    if let Some(repo) = options.repo {
        updater_cfg.repo = repo;
    }
    if let Some(mirror) = options.mirror {
        updater_cfg.mirror = mirror;
    }

    let Ok(current_exe) = std::env::current_exe() else {
        eprintln!("Failed to resolve the current executable path.");
        return 1;
    };

    if options.apply
        && !options.stage_only
        && options.version.is_none()
        && has_staged_update(&current_exe)
    {
        println!("Applying previously staged PumpkinPreserve update...");
        return match apply_staged_update(&current_exe) {
            Ok(Some(applied)) => {
                println!(
                    "Successfully updated {} to {} (previous version backed up to {}).",
                    applied.executable_path.display(),
                    applied.version,
                    applied.backup_path.display()
                );
                0
            }
            Ok(None) => {
                eprintln!("No staged update was found to apply.");
                1
            }
            Err(err) => {
                eprintln!("Failed to replace executable: {err}");
                1
            }
        };
    }

    println!(
        "Downloading and verifying PumpkinPreserve update from {}...",
        updater_cfg.effective_repo()
    );

    let staged = match stage_release_update(
        &current_exe,
        &updater_cfg,
        options.version.as_deref(),
    )
    .await
    {
        Ok(staged) => staged,
        Err(UpdaterError::AlreadyUpToDate { current }) => {
            println!("PumpkinPreserve is already up to date ({current}).");
            return 0;
        }
        Err(err) => {
            eprintln!("Update failed: {err}");
            return 1;
        }
    };

    println!(
        "Verified {} ({}, sha256={}).",
        staged.version, staged.asset_name, staged.sha256
    );

    if options.stage_only {
        println!(
            "Staged update at {}. Restart the server to apply it automatically.",
            staged.staged_path.display()
        );
        return 0;
    }

    match apply_staged_update(&current_exe) {
        Ok(Some(applied)) => {
            println!(
                "Successfully updated {} to {} (previous version backed up to {}).",
                applied.executable_path.display(),
                applied.version,
                applied.backup_path.display()
            );
            0
        }
        Ok(None) => {
            eprintln!("No staged update was found to apply.");
            1
        }
        Err(err) => {
            eprintln!("Failed to replace executable (staged update kept): {err}");
            1
        }
    }
}

#[expect(
    clippy::print_stdout,
    reason = "first-run interactive panel wizard runs before logger initialization"
)]
fn run_first_time_panel_wizard(exec_dir: &std::path::Path, config: &mut PumpkinConfig) {
    let is_subserver = config.advanced.networking.proxy.enabled;
    println!();
    println!("============================================================");
    if is_subserver {
        println!("Proxy sub-server mode detected (networking.proxy.enabled = true).");
        println!("The embedded web management panel is generally not recommended on sub-servers.");
        print!("Enable the embedded lightweight web management panel anyway? [y/N]: ");
    } else {
        println!("Welcome to PumpkinPreserve!");
        println!(
            "The embedded lightweight web management panel listens on 127.0.0.1:25590 only, uses minimal resources, and provides a live console, settings, and backups."
        );
        print!("Enable the embedded lightweight web management panel? [Y/n]: ");
    }
    let _ = std::io::stdout().flush();

    let mut input = String::new();
    let enable = if std::io::stdin().read_line(&mut input).is_ok() {
        let ans = input.trim().to_ascii_lowercase();
        if ans.is_empty() {
            !is_subserver
        } else {
            matches!(ans.as_str(), "y" | "yes")
        }
    } else {
        !is_subserver
    };

    config.advanced.panel.prompted = true;
    config.advanced.panel.enabled = enable;
    if enable && config.advanced.panel.token.is_empty() {
        config.advanced.panel.token = PanelConfig::generate_token();
    }
    let _ = persist_panel_settings(exec_dir, &config.advanced.panel);
    println!("============================================================");
    println!();
}

fn persist_panel_settings(exec_dir: &std::path::Path, panel: &PanelConfig) -> Result<(), String> {
    pumpkin_panel::config_api::save_panel_wizard_settings(
        exec_dir,
        panel.enabled,
        panel.prompted,
        &panel.token,
    )
}

fn spawn_self_restart(exe_override: Option<&std::path::Path>) {
    let exe = if let Some(path) = exe_override {
        path.to_path_buf()
    } else {
        let Ok(current) = std::env::current_exe() else {
            return;
        };
        current
    };
    let mut forwarded = Vec::new();
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "--wait-pid" {
            let _ = iter.next();
            continue;
        }
        if arg.starts_with("--wait-pid=") {
            continue;
        }
        forwarded.push(arg);
    }
    let pid = std::process::id().to_string();
    let _ = std::process::Command::new(exe)
        .arg("--wait-pid")
        .arg(pid)
        .args(forwarded)
        .spawn();
}

fn print_support_links_and_warning() {
    warn!(
        "{}",
        TextComponent::text(DEVELOPMENT_NOTICE)
            .color_named(NamedColor::DarkRed)
            .to_pretty_console(),
    );
    info!(
        "Report issues on {}",
        TextComponent::text(ISSUES_URL)
            .color_named(NamedColor::DarkAqua)
            .to_pretty_console()
    );
    info!(
        "Join our {} for community support: {}",
        TextComponent::text("Discord")
            .color_named(NamedColor::DarkBlue)
            .to_pretty_console(),
        TextComponent::text(DISCORD_URL)
            .color_named(NamedColor::Aqua)
            .to_pretty_console()
    );
    info!(
        "Consider {} to {}",
        TextComponent::text("Donating")
            .color_named(NamedColor::DarkPurple)
            .to_pretty_console(),
        TextComponent::text(DONATE_URL)
            .color_named(NamedColor::Gold)
            .to_pretty_console()
    );
}
