use std::path::PathBuf;

use clap::Parser;

/// Selects the server startup path.
#[derive(Debug, Eq, PartialEq)]
pub enum StartupCommand {
    DedicatedServer(DedicatedServerOptions),
    GameTestServer(GameTestOptions),
    CheckUpdate(UpdateCliOptions),
    Update(UpdateCliOptions),
}

/// Options for the `check-update` and `update` CLI subcommands.
#[derive(Debug, Eq, Parser, PartialEq, Clone, Default)]
#[command(name = "pumpkin")]
pub struct UpdateCliOptions {
    /// Specific release tag to download (defaults to latest).
    #[arg(long)]
    pub version: Option<String>,
    /// Override GitHub repository (`owner/repo`).
    #[arg(long)]
    pub repo: Option<String>,
    /// Optional download mirror URL prefix.
    #[arg(long)]
    pub mirror: Option<String>,
    /// Stage the update only without replacing the binary immediately.
    #[arg(long = "stage-only")]
    pub stage_only: bool,
    /// Apply an already-staged update if present (or download and apply the latest release).
    #[arg(long)]
    pub apply: bool,
    /// Run non-interactively without confirmation prompts.
    #[arg(long, short = 'y')]
    pub yes: bool,
}

/// Holds the options for a `GameTest` server run.
#[derive(Debug, Eq, PartialEq)]
pub struct GameTestOptions {
    pub universe: PathBuf,
    pub report: Option<PathBuf>,
    pub tests: Option<String>,
    pub verify: bool,
    pub repeat_count: i32,
    pub packs: Option<PathBuf>,
}

#[derive(Parser)]
#[command(name = "pumpkin")]
struct GameTestArgs {
    /// The path to the test server world. Only empty or marked `GameTest` folders are replaced.
    #[arg(long, default_value = "gametestserver")]
    universe: PathBuf,
    /// Exports results in a JUnit-like XML report (default: report.xml).
    #[arg(long, num_args = 0..=1, default_missing_value = "report.xml")]
    report: Option<PathBuf>,
    /// Which test(s) to run (namespaced ID selector using wildcards). Empty means run all.
    #[arg(long, num_args = 0..=1, default_missing_value = "")]
    tests: Option<String>,
    /// Runs the tests specified with `test` or `testNamespace` 100 times for each 90 degree rotation step.
    #[arg(long)]
    verify: bool,
    /// Runs each of the specified tests this many times.
    #[arg(
        long = "repeatCount",
        default_value_t = 1,
        value_parser = clap::value_parser!(i32).range(1..)
    )]
    repeat_count: i32,
    /// A folder of datapacks to include in the world.
    #[arg(long)]
    packs: Option<PathBuf>,
}

/// Holds the recognised options for dedicated startup.
#[derive(Debug, Eq, Parser, PartialEq)]
#[command(name = "pumpkin")]
pub struct DedicatedServerOptions {
    #[arg(long = "convert-world")]
    pub convert_world: Option<String>,
    #[arg(long = "init-settings", alias = "initSettings")]
    pub init_settings: bool,
    #[arg(long = "force-upgrade", alias = "forceUpgrade")]
    pub force_upgrade: bool,
    /// Run the interactive first-time setup wizard (or apply non-interactive flags) and exit.
    #[arg(long = "setup", alias = "install")]
    pub setup: bool,
    /// Accept defaults and never block on interactive prompts.
    #[arg(long = "yes", short = 'y')]
    pub yes: bool,
    /// Internal option used during self-restart to wait briefly for the previous PID to exit.
    #[arg(long = "wait-pid", hide = true)]
    pub wait_pid: Option<u32>,
}

fn parse_dedicated_args(
    args: Vec<String>,
    mut warn_unknown: impl FnMut(&str),
) -> Result<DedicatedServerOptions, clap::Error> {
    let mut known = vec!["pumpkin".to_string()];
    let mut args = args.into_iter().peekable();
    while let Some(arg) = args.next() {
        let (flag, inline_value) = arg
            .split_once('=')
            .map_or((arg.as_str(), false), |(flag, _)| (flag, true));
        match flag {
            "--convert-world" | "--wait-pid" => {
                known.push(arg);
                if !inline_value {
                    known.extend(args.next_if(|value| !value.starts_with('-')));
                }
            }
            "--init-settings"
            | "--initSettings"
            | "--force-upgrade"
            | "--forceUpgrade"
            | "--setup"
            | "--install"
            | "--yes"
            | "-y" => {
                known.push(arg);
            }
            _ => warn_unknown(&arg),
        }
    }
    DedicatedServerOptions::try_parse_from(known)
}

/// Selects `check-update`, `update`, `GameTest` mode, or dedicated server startup.
/// Unknown dedicated server arguments are reported through `warn_unknown`.
pub fn parse_startup_command(
    args: impl IntoIterator<Item = String>,
    warn_unknown: impl FnMut(&str),
) -> Result<StartupCommand, clap::Error> {
    let args: Vec<String> = args.into_iter().collect();
    if let Some(first) = args.first().map(String::as_str) {
        if matches!(first, "check-update" | "--check-update") {
            let options = UpdateCliOptions::try_parse_from(
                std::iter::once("pumpkin".to_string()).chain(args.into_iter().skip(1)),
            )?;
            return Ok(StartupCommand::CheckUpdate(options));
        }
        if matches!(first, "update" | "--update") {
            let options = UpdateCliOptions::try_parse_from(
                std::iter::once("pumpkin".to_string()).chain(args.into_iter().skip(1)),
            )?;
            return Ok(StartupCommand::Update(options));
        }
    }

    if !args.iter().any(|arg| {
        arg == "--tests" || arg.starts_with("--tests=") || matches!(arg.as_str(), "-h" | "--help")
    }) {
        return parse_dedicated_args(args, warn_unknown).map(StartupCommand::DedicatedServer);
    }

    let options = GameTestArgs::try_parse_from(std::iter::once("pumpkin".to_string()).chain(args))?;
    Ok(StartupCommand::GameTestServer(GameTestOptions {
        universe: options.universe,
        report: options.report,
        tests: options.tests,
        verify: options.verify,
        repeat_count: options.repeat_count,
        packs: options.packs,
    }))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{GameTestOptions, StartupCommand, parse_startup_command};

    #[test]
    fn dedicated_startup_ignores_unknown_arguments() {
        let args = [
            "nogui",
            "--convert-world",
            "anvil",
            "--unknown-option",
            "--initSettings",
        ];
        let mut reported = Vec::new();
        let command = parse_startup_command(args.into_iter().map(str::to_owned), |arg| {
            reported.push(arg.to_owned());
        });
        assert!(matches!(
            command,
            Ok(StartupCommand::DedicatedServer(options))
                if options.convert_world.as_deref() == Some("anvil")
                    && options.init_settings
        ));
        assert_eq!(reported, ["nogui", "--unknown-option"]);
    }

    #[test]
    fn startup_still_rejects_invalid_known_options() {
        for args in [
            ["nogui", "--convert-world"],
            ["--tests", "--unknown-option"],
        ] {
            assert!(parse_startup_command(args.into_iter().map(str::to_owned), |_| {}).is_err());
        }
    }

    #[test]
    fn report_flag_uses_default_or_explicit_path() {
        for (args, expected) in [
            (vec!["--tests", "--report"], "report.xml"),
            (vec!["--tests", "--report", "custom.xml"], "custom.xml"),
        ] {
            let command = parse_startup_command(args.into_iter().map(str::to_owned), |_| {});
            assert!(matches!(
                command,
                Ok(StartupCommand::GameTestServer(GameTestOptions {
                    report: Some(path),
                    ..
                })) if path == Path::new(expected)
            ));
        }
    }

    #[test]
    fn parses_check_update_and_update_cli_commands() {
        let check = parse_startup_command(
            [
                "check-update",
                "--repo",
                "custom/repo",
                "--mirror",
                "https://mirror.example",
            ]
            .into_iter()
            .map(str::to_owned),
            |_| {},
        );
        assert!(matches!(
            check,
            Ok(StartupCommand::CheckUpdate(opts))
                if opts.repo.as_deref() == Some("custom/repo")
                    && opts.mirror.as_deref() == Some("https://mirror.example")
        ));

        let update = parse_startup_command(
            [
                "update",
                "--version",
                "v0.4.0",
                "--stage-only",
                "--yes",
            ]
            .into_iter()
            .map(str::to_owned),
            |_| {},
        );
        assert!(matches!(
            update,
            Ok(StartupCommand::Update(opts))
                if opts.version.as_deref() == Some("v0.4.0")
                    && opts.stage_only
                    && !opts.apply
                    && opts.yes
        ));

        let apply = parse_startup_command(
            ["update", "--apply"].into_iter().map(str::to_owned),
            |_| {},
        );
        assert!(matches!(
            apply,
            Ok(StartupCommand::Update(opts)) if opts.apply && !opts.stage_only
        ));
    }

    #[test]
    fn parses_setup_and_yes_flags() {
        let setup_yes = parse_startup_command(
            ["--setup", "--yes"].into_iter().map(str::to_owned),
            |_| {},
        );
        assert!(matches!(
            setup_yes,
            Ok(StartupCommand::DedicatedServer(opts)) if opts.setup && opts.yes
        ));

        let install_alias =
            parse_startup_command(std::iter::once("--install").map(str::to_owned), |_| {});
        assert!(matches!(
            install_alias,
            Ok(StartupCommand::DedicatedServer(opts)) if opts.setup && !opts.yes
        ));
    }
}
