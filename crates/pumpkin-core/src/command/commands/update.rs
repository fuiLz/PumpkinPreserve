use std::borrow::Cow;

use pumpkin_util::{
    PermissionLvl,
    permission::{Permission, PermissionDefault, PermissionRegistry},
    text::{TextComponent, click::ClickEvent, color::NamedColor},
};

use crate::{
    command::{
        argument_builder::{ArgumentBuilder, command, literal},
        context::command_context::CommandContext,
        node::{CommandExecutor, CommandExecutorResult, dispatcher::CommandDispatcher},
    },
    updater::{UpdaterError, check_latest_release, stage_release_update},
};

const DESCRIPTION: &str = "Check for or stage PumpkinPreserve server updates.";
const PERMISSION: &str = "pumpkin:command.update";
const CARGO_PKG_VERSION: &str = env!("CARGO_PKG_VERSION");

struct CheckExecutor;
struct StageExecutor;

impl CommandExecutor for CheckExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let Some(server) = context.server.clone() else {
            return Ok(0);
        };
        let source = context.source.clone();
        let updater_cfg = server.advanced_config.updater.clone();

        source.send_message(
            TextComponent::text(format!(
                "Checking {} for updates (current: {CARGO_PKG_VERSION})...",
                updater_cfg.effective_repo()
            ))
            .color_named(NamedColor::Gray),
        );

        server.spawn_task(async move {
            match check_latest_release(&updater_cfg, CARGO_PKG_VERSION).await {
                Ok(Some(release)) => {
                    let msg = TextComponent::text("Update available: ")
                        .color_named(NamedColor::Yellow)
                        .add_child(
                            TextComponent::text(release.tag_name.clone())
                                .color_named(NamedColor::Green)
                                .bold(),
                        )
                        .add_child(
                            TextComponent::text(format!(" (current: {CARGO_PKG_VERSION}) "))
                                .color_named(NamedColor::Gray),
                        )
                        .add_child(
                            TextComponent::text(release.html_url.clone())
                                .color_named(NamedColor::Aqua)
                                .underlined()
                                .click_event(ClickEvent::OpenUrl {
                                    url: Cow::from(release.html_url.clone()),
                                }),
                        );
                    source.send_message(msg);
                    if let Some(body) = release.body.as_deref()
                        && let Some(first_line) = body.lines().find(|l| !l.trim().is_empty())
                    {
                        source.send_message(
                            TextComponent::text(format!("Notes: {}", first_line.trim()))
                                .color_named(NamedColor::Gray),
                        );
                    }
                    source.send_message(
                        TextComponent::text(
                            "Run `/update apply` to download and stage this release for the next restart.",
                        )
                        .color_named(NamedColor::Gold),
                    );
                }
                Ok(None) => {
                    source.send_message(
                        TextComponent::text(format!(
                            "PumpkinPreserve is up to date ({CARGO_PKG_VERSION})."
                        ))
                        .color_named(NamedColor::Green),
                    );
                }
                Err(err) => {
                    source.send_message(
                        TextComponent::text(format!("Update check failed: {err}"))
                            .color_named(NamedColor::Red),
                    );
                }
            }
        });

        Ok(1)
    }
}

impl CommandExecutor for StageExecutor {
    fn execute(&self, context: &CommandContext) -> CommandExecutorResult {
        let Some(server) = context.server.clone() else {
            return Ok(0);
        };
        let source = context.source.clone();
        let updater_cfg = server.advanced_config.updater.clone();

        let Ok(current_exe) = std::env::current_exe() else {
            source.send_message(
                TextComponent::text("Cannot determine the current server executable path.")
                    .color_named(NamedColor::Red),
            );
            return Ok(0);
        };

        source.send_message(
            TextComponent::text("Downloading and verifying the latest release...")
                .color_named(NamedColor::Yellow),
        );

        server.spawn_task(async move {
            match stage_release_update(&current_exe, &updater_cfg, None).await {
                Ok(staged) => {
                    let auto_note = if updater_cfg.auto_apply_on_restart {
                        "Restart the server to apply the update automatically (previous binary will be backed up to .bak)."
                    } else {
                        "auto_apply_on_restart is disabled; enable it under [updater] in pumpkin.toml or run `pumpkin update --apply`."
                    };
                    source.send_message(
                        TextComponent::text(format!(
                            "Verified and staged {} ({}, sha256={}...). {auto_note}",
                            staged.version,
                            staged.asset_name,
                            &staged.sha256[..12.min(staged.sha256.len())]
                        ))
                        .color_named(NamedColor::Green),
                    );
                }
                Err(UpdaterError::AlreadyUpToDate { current }) => {
                    source.send_message(
                        TextComponent::text(format!(
                            "PumpkinPreserve is already up to date ({current})."
                        ))
                        .color_named(NamedColor::Green),
                    );
                }
                Err(err) => {
                    source.send_message(
                        TextComponent::text(format!("Failed to stage update: {err}"))
                            .color_named(NamedColor::Red),
                    );
                }
            }
        });

        Ok(1)
    }
}

pub fn register(dispatcher: &mut CommandDispatcher, registry: &PermissionRegistry) {
    registry.register_permission_or_panic(Permission::new(
        PERMISSION,
        DESCRIPTION,
        PermissionDefault::Op(PermissionLvl::Four),
    ));

    dispatcher.register(
        command("update", DESCRIPTION)
            .requires(PERMISSION)
            .then(literal("check").executes(CheckExecutor))
            .then(literal("apply").executes(StageExecutor))
            .executes(CheckExecutor),
    );
}
