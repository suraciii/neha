//! The rules for sharing a Bot and the text that reports them.

use anyhow::{Context as _, Result, bail};
use neha::id::Id;
use neha::record::BotAccess;
use neha::surface::CommandCall;
use serde_json::Value;

use super::{id_of, text_of};
use crate::client;
use crate::client::Credential;

/// The access a `bot share` asks for.
///
/// The option pair says which sharing it is: `--everyone` names no User and
/// `--user` names at least one, so a command that passes both or neither is
/// refused before the Space sees it.
pub(super) async fn shared_access(
    credential: &Credential,
    everyone: bool,
    users: &[String],
) -> Result<BotAccess> {
    match (everyone, users) {
        (true, []) => Ok(BotAccess::Everyone),
        (false, []) => {
            bail!("a share names --everyone or at least one --user, not neither")
        }
        (true, _) => bail!("a share names --everyone or --user, not both"),
        (false, users) => {
            let listed = space_users(credential).await?;
            let users = users
                .iter()
                .map(|user| listed_user(&listed, user))
                .collect::<Result<Vec<_>>>()?;
            Ok(BotAccess::Named { users })
        }
    }
}

/// The access a `bot unshare` asks for.
///
/// Without a `--user` the Bot goes back to its owner alone. With one the named
/// list is read first and the named Users are taken out of it; the Users that
/// stay are sent, so a list that empties records the owner alone.
pub(super) async fn unshared_access(
    credential: &Credential,
    bot: Id,
    users: &[String],
) -> Result<BotAccess> {
    if users.is_empty() {
        return Ok(BotAccess::OwnerOnly);
    }
    let listed = space_users(credential).await?;
    let removed = users
        .iter()
        .map(|user| listed_user(&listed, user))
        .collect::<Result<Vec<_>>>()?;
    let shown = client::command(credential, CommandCall::BotShow { bot }).await?;
    // An `everyone` list names no User to take out: naming who MAY use it is a
    // new list, not a removal, and guessing would take the Bot from everyone.
    if shown["bot"]["access"]["kind"].as_str() == Some("everyone") {
        bail!(
            "the Bot is shared with everyone: name the Users who MAY use it with \
             `neha bot share {bot} --user <name|id>`"
        );
    }
    let remaining = shown["bot"]["access"]["users"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|user| user.parse::<Id>().ok())
        .filter(|user| !removed.contains(user))
        .collect::<Vec<_>>();
    if remaining.is_empty() {
        return Ok(BotAccess::OwnerOnly);
    }
    Ok(BotAccess::Named { users: remaining })
}

/// Reads the Space's Users, with the display name each holds.
pub(super) async fn space_users(credential: &Credential) -> Result<Vec<(Id, String)>> {
    let result = client::command(credential, CommandCall::UserList).await?;
    result
        .as_array()
        .with_context(|| "the answer carries no User list")?
        .iter()
        .map(|user| {
            Ok((
                id_of(user, "id")?,
                text_of(user, "display_name")?.to_owned(),
            ))
        })
        .collect()
}

/// Resolves the User a `share --user` value names.
///
/// A listed identifier wins, so a User is never read as a name; otherwise the
/// value is a display name, and a name several Users share names no one User:
/// the refusal lists their identifiers instead of guessing which one was
/// meant.
pub(super) fn listed_user(users: &[(Id, String)], value: &str) -> Result<Id> {
    let parsed = value.parse::<Id>().ok();
    if let Some(id) = parsed
        && let Some((id, _)) = users.iter().find(|(listed, _)| *listed == id)
    {
        return Ok(*id);
    }
    let mut named = users.iter().filter(|(_, name)| name == value);
    match (named.next(), named.next()) {
        (Some((id, _)), None) => Ok(*id),
        (Some(_), Some(_)) => bail!(
            "several Users are named {value}: {}",
            users
                .iter()
                .filter(|(_, name)| name == value)
                .map(|(id, _)| id.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        (None, _) => match parsed {
            Some(_) => bail!("no User has the identifier {value}"),
            None => bail!("no User is named {value}"),
        },
    }
}

/// The text that says who may use a Bot.
///
/// A named access prints the display names it lists, in the order the record
/// holds them; a User the Space's list no longer holds prints its identifier.
pub(super) fn sharing_label(access: &Value, users: &[(Id, String)]) -> String {
    match access["kind"].as_str() {
        Some("everyone") => "everyone".to_owned(),
        Some("named") => access["users"]
            .as_array()
            .map(|named| {
                named
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|id| listed_name(users, id))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_else(|| "owner only".to_owned()),
        _ => "owner only".to_owned(),
    }
}

/// The display name a listed User holds, or its identifier when the list has
/// none.
fn listed_name(users: &[(Id, String)], id: &str) -> String {
    id.parse::<Id>()
        .ok()
        .and_then(|id| users.iter().find(|(listed, _)| *listed == id))
        .map(|(_, name)| name.clone())
        .unwrap_or_else(|| id.to_owned())
}

/// The sharing line a command prints, reading the Space's User list only when a
/// named access needs the display names.
pub(super) async fn sharing_line(credential: &Credential, access: &Value) -> Result<String> {
    let users = if named_sharing_access(access) {
        space_users(credential).await?
    } else {
        Vec::new()
    };
    Ok(sharing_label(access, &users))
}

/// Whether one access value names the Users who may use a Bot.
pub(super) fn named_sharing_access(access: &Value) -> bool {
    access["kind"].as_str() == Some("named")
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;
    use neha::id::Id;
    use serde_json::json;

    use super::super::super::{Cli, Top};
    use super::super::BotCommand;
    use super::{listed_user, sharing_label};

    fn parse(args: &[&str]) -> Top {
        Cli::try_parse_from(std::iter::once("neha").chain(args.iter().copied()))
            .unwrap()
            .command
    }

    #[test]
    fn the_bot_sharing_commands_parse() {
        let bot = Id::new();
        let bot_text = bot.to_string();
        match parse(&["bot", "share", bot_text.as_str(), "--everyone"]) {
            Top::Bot {
                command:
                    BotCommand::Share {
                        bot: shown,
                        everyone,
                        users,
                    },
            } => {
                assert_eq!(shown, bot);
                assert!(everyone);
                assert!(users.is_empty());
            }
            _ => panic!("bot share did not parse"),
        }
        match parse(&[
            "bot",
            "share",
            bot_text.as_str(),
            "--user",
            "Ada",
            "--user",
            "Eve",
        ]) {
            Top::Bot {
                command:
                    BotCommand::Share {
                        bot: shown,
                        everyone,
                        users,
                    },
            } => {
                assert_eq!(shown, bot);
                assert!(!everyone);
                assert_eq!(users, ["Ada", "Eve"]);
            }
            _ => panic!("bot share --user did not parse"),
        }
        match parse(&["bot", "unshare", bot_text.as_str(), "--user", "Ada"]) {
            Top::Bot {
                command: BotCommand::Unshare { bot: shown, users },
            } => {
                assert_eq!(shown, bot);
                assert_eq!(users, ["Ada"]);
            }
            _ => panic!("bot unshare did not parse"),
        }

        // `bot unshare` shares with no one, so it takes no `--everyone`.
        let refused =
            Cli::try_parse_from(["neha", "bot", "unshare", bot_text.as_str(), "--everyone"]);
        assert!(refused.is_err(), "`bot unshare --everyone` must be refused");
    }

    #[test]
    fn a_listed_user_is_read_as_an_identifier_then_a_name() {
        let ada = Id::new();
        let eve = Id::new();
        let listed = [
            (ada, "Ada".to_owned()),
            // Two Users share one display name, so the name alone names
            // neither of them.
            (eve, "Eve".to_owned()),
            (Id::new(), "Eve".to_owned()),
        ];

        assert_eq!(listed_user(&listed, &ada.to_string()).unwrap(), ada);
        assert_eq!(listed_user(&listed, &eve.to_string()).unwrap(), eve);
        // A display name is read when it names exactly one User.
        assert_eq!(listed_user(&listed, "Ada").unwrap(), ada);
        // An identifier no User holds is not read as a name.
        let stranger = Id::new().to_string();
        let refused = listed_user(&listed, &stranger).unwrap_err();
        assert!(
            refused.to_string().contains("no User has the identifier"),
            "{refused}"
        );
        let ambiguous = listed_user(&listed, "Eve").unwrap_err();
        assert!(
            ambiguous
                .to_string()
                .contains("several Users are named Eve"),
            "{ambiguous}"
        );
        let unknown = listed_user(&listed, "Mallory").unwrap_err();
        assert!(
            unknown.to_string().contains("no User is named Mallory"),
            "{unknown}"
        );
    }

    #[test]
    fn a_sharing_label_names_the_users_a_named_access_lists() {
        let ada = Id::new();
        let listed = [(ada, "Ada".to_owned())];

        assert_eq!(
            sharing_label(&json!({"kind": "owner_only"}), &[]),
            "owner only"
        );
        assert_eq!(sharing_label(&json!({"kind": "everyone"}), &[]), "everyone");
        assert_eq!(
            sharing_label(
                &json!({"kind": "named", "users": [ada.to_string()]}),
                &listed
            ),
            "Ada"
        );
        // A User the list no longer holds prints its identifier.
        let gone = Id::new();
        assert_eq!(
            sharing_label(
                &json!({"kind": "named", "users": [gone.to_string()]}),
                &listed
            ),
            gone.to_string()
        );
    }
}
