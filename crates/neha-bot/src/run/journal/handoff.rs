//! Handoff targets within one Group.
//!
//! Resolves the Bot a Run hands work to by identifier or exact Group name,
//! and names the Bots a Handoff may offer.

use neha::id::Id;
use neha_loop::LoopError;
use neha_record::state::State;

/// The guidance a successful Handoff returns so the Model ends its turn.
pub const HANDOFF_NOTE: &str =
    "Handoff recorded and target Bot queued. End your turn now without sending another message.";

/// Returns the Bot members a Run in `chat` may hand work to.
///
/// A member whose Bot the state does not hold cannot be named, so it is
/// absent: every refusal then lists only Bots the Group can resolve.
pub fn group_bot_members(state: &State, chat: Id) -> Result<Vec<(Id, String)>, LoopError> {
    // Handoff targets belong to this Thread's container, including a Board.
    let (members, _) = state
        .threaded_members(chat)
        .ok_or_else(|| LoopError::Record("this Run is not in a Group".to_owned()))?;
    Ok(members
        .iter()
        .filter_map(|member| match member.member {
            neha::record::GroupMemberRef::Bot { id } => {
                state.bots.get(&id).map(|bot| (id, bot.name.clone()))
            }
            _ => None,
        })
        .collect())
}

/// Resolves a Handoff target by Bot id or exact Group Bot name.
///
/// A Bot id wins over a name that happens to look like one. A name match
/// ignores case and one optional leading `@`. Unknown or ambiguous targets
/// are refused with the Group's Bot names and ids, so the Model can correct
/// the call on its next step. The source Bot is not offered as a target: a
/// Handoff to itself is refused by the Handoff write.
pub fn resolve_handoff_target(
    members: &[(Id, String)],
    source: Id,
    to: &str,
) -> Result<Id, String> {
    let wanted = to.trim();
    if let Ok(id) = wanted.parse::<Id>() {
        return if members.iter().any(|(member, _)| *member == id) {
            Ok(id)
        } else {
            Err(unknown_handoff_target(wanted, members, source))
        };
    }
    let wanted = wanted.strip_prefix('@').unwrap_or(wanted).trim();
    // The source Bot is never a target, so a Bot that shares its name must not
    // read as an ambiguity, and the source never appears in the candidates.
    let matches: Vec<&(Id, String)> = members
        .iter()
        .filter(|(id, _)| *id != source)
        .filter(|(_, name)| name.trim().to_lowercase() == wanted.to_lowercase())
        .collect();
    match matches.as_slice() {
        [] => Err(unknown_handoff_target(wanted, members, source)),
        [(id, _)] => Ok(*id),
        _ => {
            let candidates = matches
                .iter()
                .map(|(id, name)| format!("{name} ({id})"))
                .collect::<Vec<_>>()
                .join(", ");
            Err(format!(
                "Ambiguous Group Bot \"{wanted}\". Bots with that name in this Group: {candidates}."
            ))
        }
    }
}

/// The refusal for a target no Group Bot matches.
fn unknown_handoff_target(name: &str, members: &[(Id, String)], source: Id) -> String {
    let candidates = members
        .iter()
        .filter(|(id, _)| *id != source)
        .map(|(id, name)| format!("{name} ({id})"))
        .collect::<Vec<_>>()
        .join(", ");
    if candidates.is_empty() {
        format!("Unknown Group Bot \"{name}\". This Group has no other Bot member.")
    } else {
        format!("Unknown Group Bot \"{name}\". Available Bots in this Group: {candidates}.")
    }
}
