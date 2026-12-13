//! A Bot's coding-agent CLI login bridges on a Local Computer.
//!
//! A bridge is symbolic: it names an installed CLI, never a path. The
//! Computer reads that CLI's one minimal auth file and stages a private copy
//! for a command's sandbox, so the owner never grants the login directory and
//! the token never travels to the Space.

use anyhow::{Result, bail};
use neha::id::Id;
use neha::surface::{BotUpdate, CliBridge, CommandCall};
use neha_space::commands::responses::BotShowResult;
use neha_space::state::{BotView, ComputerView};

use super::access_update;
use crate::client;
use crate::client::Credential;

/// Every preset, so a list states each one's state rather than only the set
/// ones: an owner reads "off" as a decision, not as a missing row.
const ALL: [CliBridge; 3] = [CliBridge::Codex, CliBridge::Pi, CliBridge::ClaudeCode];

/// Parses one preset name.
pub(super) fn parse_cli_bridge(value: &str) -> Result<CliBridge> {
    match value {
        "codex" => Ok(CliBridge::Codex),
        "pi" => Ok(CliBridge::Pi),
        "claude-code" => Ok(CliBridge::ClaudeCode),
        other => bail!("expects codex, pi, or claude-code, not {other:?}"),
    }
}

/// The name a preset prints as.
pub(super) fn bridge_label(bridge: CliBridge) -> &'static str {
    match bridge {
        CliBridge::Codex => "codex",
        CliBridge::Pi => "pi",
        CliBridge::ClaudeCode => "claude-code",
    }
}

/// Lists the Local Computer's CLI login bridges.
pub(super) async fn list(credential: &Credential, bot: Id, computer: Option<Id>) -> Result<()> {
    let shown: BotShowResult =
        client::command_typed(credential, CommandCall::BotShow { bot }).await?;
    let view = &shown.bot.bot;
    if !super::owns_bot(credential, view) {
        bail!("only the Bot's owner reads its CLI login bridges");
    }
    let target = computer.unwrap_or(view.computer);
    let computer_view = computer_view(credential, target).await?;
    let bridges = access_of(view, target).cli_bridges;
    println!("Bot {} ({})", view.id, view.name);
    println!("  Computer: {} ({})", computer_view.id, computer_view.name);
    for bridge in ALL {
        let state = if bridges.contains(&bridge) {
            "on"
        } else {
            "off"
        };
        println!("  {:<12} {state}", bridge_label(bridge));
    }
    if !bridges.is_empty() {
        println!(
            "  Each enabled login is copied into the Bot's shells for one command at a time; remove one at any time."
        );
    }
    if !computer_view.supports_cli_bridges {
        println!(
            "  This Computer's daemon cannot receive CLI login bridges yet; update Neha on that machine."
        );
    }
    Ok(())
}

/// Adds or removes one CLI login bridge, then prints the resulting state.
pub(super) async fn write(
    credential: &Credential,
    bot: Id,
    bridge: CliBridge,
    add: bool,
    computer: Option<Id>,
) -> Result<()> {
    let shown: BotShowResult =
        client::command_typed(credential, CommandCall::BotShow { bot }).await?;
    let view = &shown.bot.bot;
    if !super::owns_bot(credential, view) {
        bail!("only the Bot's owner changes its CLI login bridges");
    }
    let target = computer.unwrap_or(view.computer);
    let mut bridges = access_of(view, target).cli_bridges;
    if add {
        if !bridges.insert(bridge) {
            bail!("the Bot already bridges the {} login", bridge_label(bridge));
        }
    } else if !bridges.remove(&bridge) {
        bail!(
            "the Bot has no {} CLI login bridge to remove",
            bridge_label(bridge)
        );
    }
    let update = BotUpdate {
        bot,
        computer: Some(target),
        cli_bridges: Some(bridges.into_iter().collect()),
        ..access_update(bot)
    };
    let result: BotView = super::access::update_access(credential, update).await?;
    let updated = access_of(&result, target).cli_bridges;
    println!("Bot {} ({})", result.id, result.name);
    println!("  Computer: {target}");
    for bridge in ALL {
        let state = if updated.contains(&bridge) {
            "on"
        } else {
            "off"
        };
        println!("  {:<12} {state}", bridge_label(bridge));
    }
    Ok(())
}

/// The access one Computer carries on a Bot view.
fn access_of(bot: &BotView, computer: Id) -> neha_space::state::ComputerAccess {
    bot.computer_access
        .get(&computer)
        .cloned()
        .unwrap_or_default()
}

/// Reads one Computer the caller owns.
async fn computer_view(credential: &Credential, computer: Id) -> Result<ComputerView> {
    let computers: Vec<ComputerView> =
        client::command_typed(credential, CommandCall::ComputerList).await?;
    computers
        .into_iter()
        .find(|known| known.id == computer)
        .ok_or_else(|| anyhow::anyhow!("no such Computer"))
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;

    use super::{ALL, bridge_label, parse_cli_bridge};
    use crate::cli::{Cli, Top};

    use super::super::BotBridgeCommand;

    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn the_bridge_commands_name_one_preset_and_one_computer() {
        let bot = Id::new();
        let computer = Id::new();
        let bot_text = bot.to_string();
        let computer_text = computer.to_string();
        match parse(&["bot", "bridge", "add", &bot_text, "codex"]) {
            Top::Bot {
                command:
                    super::super::BotCommand::Bridge {
                        command:
                            BotBridgeCommand::Add {
                                bot: shown,
                                bridge,
                                computer: None,
                            },
                    },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(bridge, neha::surface::CliBridge::Codex);
            }
            _ => panic!("bot bridge add did not parse"),
        }
        match parse(&[
            "bot",
            "bridge",
            "remove",
            &bot_text,
            "claude-code",
            "--computer",
            &computer_text,
        ]) {
            Top::Bot {
                command:
                    super::super::BotCommand::Bridge {
                        command:
                            BotBridgeCommand::Remove {
                                bot: shown,
                                bridge,
                                computer: Some(named),
                            },
                    },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(bridge, neha::surface::CliBridge::ClaudeCode);
                assert_eq!(named, computer);
            }
            _ => panic!("bot bridge remove did not parse"),
        }
        assert!(matches!(
            parse(&["bot", "bridge", "list", &bot_text]),
            Top::Bot {
                command: super::super::BotCommand::Bridge {
                    command: BotBridgeCommand::List { .. }
                }
            }
        ));
    }

    #[test]
    fn every_preset_round_trips_through_its_cli_name() {
        for bridge in ALL {
            let name = bridge_label(bridge);
            assert_eq!(parse_cli_bridge(name).unwrap(), bridge);
        }
        assert!(parse_cli_bridge("gemini").is_err());
    }
}
