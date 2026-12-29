//! Moving a Bot to another Computer its owner owns.

use super::*;

/// Moves a Bot to another Computer its owner owns.
///
/// A move only writes the record: the Bot keeps its Chat, Messages, memory,
/// and delivered Files, while its working files stay on the old Computer. The
/// run queue is woken so runs that were waiting for the old Computer start on
/// the new one; a run already working keeps the Computer it started on.
pub(crate) async fn bot_move(
    context: &BotsEnv<'_>,
    account: &Account,
    command_id: Id,
    fingerprint: String,
    bot: Id,
    computer: Id,
) -> Result<Outcome, ApiError> {
    // Authorization runs before any replay: the recorded result names the Bot
    // and both Computers, so an account that does not own them must not read
    // it. The Computer the command saw is read here, before it waits for the
    // Bot's admit lock: a move that waited behind another move is refused
    // instead of silently becoming a second, different move.
    let observed = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let owned = state
            .owned_bot(bot, account.id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        let to_view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if to_view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        owned.computer
    };
    // A recorded move answers from the record; it must not hold the Bot's
    // place while it waits for the recorded result.
    if let Some(outcome) =
        replay_owned(context.core.store, command_id, &fingerprint, account).await?
    {
        return Ok(outcome);
    }
    // Taking the next place and recording the move happen under the Bot's
    // admit lock, so its check of the Bot's Computer and the event it appends
    // cannot interleave with another move, or with the pump starting the next
    // run. Global lock order: Bot admit, then Computer assignments.
    let _admit = context.core.runs.admit(bot).await;
    // The Computer's sharing and occupancy are read under the assignment lock:
    // a ComputerUpdate that holds it could otherwise switch this Computer to
    // Exclusive between the snapshot and the move.
    let _assignment = context.core.locks.computer_assignments().await;
    let (bot_view, from_view, to_view, from_last) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let bot_view = state
            .owned_bot(bot, account.id)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Bot"))?;
        if state.bots.get(&bot).map(|bot| bot.computer) != Some(observed) {
            return Err(ApiError::invalid_argument(
                "the Bot moved while the command was waiting; show it and try again",
            ));
        }
        let from_view = state
            .computers
            .get(&bot_view.computer)
            .cloned()
            .ok_or_else(|| ApiError::internal("the Bot has no Computer"))?;
        let to_view = state
            .computers
            .get(&computer)
            .cloned()
            .ok_or_else(|| ApiError::not_found("no such Computer"))?;
        if to_view.owner != account.id {
            return Err(ApiError::not_found("no such Computer"));
        }
        let from_last = state
            .bots
            .values()
            .all(|other| other.id == bot || other.computer != from_view.id);
        (bot_view, from_view, to_view, from_last)
    };
    if bot_view.computer == computer {
        return Err(ApiError::invalid_argument(
            "the Bot already works on that Computer",
        ));
    }
    {
        // One primary-key point lookup proves the target Computer's folder is
        // free, owned by this Bot already, or held by another Bot or a deleted
        // Bot's tombstone. The stored key uses full Unicode lowercase.
        let folder = bot_view.effective_workspace_dir().to_lowercase();
        let reservations = context
            .core
            .store
            .reader()
            .bot_workspace_dir_reservations(computer, vec![folder.clone()])
            .await
            .map_err(store_error)?;
        if let Some(owner) = reservations.get(&folder).copied()
            && owner != Some(bot)
        {
            let live_other = owner.is_some_and(|owner| {
                context
                    .core
                    .state
                    .read()
                    .map(|state| {
                        state
                            .bots
                            .get(&owner)
                            .is_some_and(|other| other.computer == computer)
                    })
                    .unwrap_or(false)
            });
            return Err(ApiError::invalid_argument(if live_other {
                "another Bot on that Computer already uses this Bot's folder"
            } else {
                "another Bot or a deleted Bot's folder on that Computer already reserves this Bot's folder"
            }));
        }
    }
    if to_view.sharing == ComputerSharing::Exclusive {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        // The moving Bot may already hold a Grant on its destination. The
        // reducer excludes that Bot from its exclusive occupancy check, so the
        // command must exclude it too; it is not another owner of the machine.
        if computer_users(&state, computer)
            .iter()
            .any(|user| *user != bot)
        {
            return Err(ApiError::invalid_argument(
                "that Computer is exclusive and already has a Bot; make it shared first",
            ));
        }
    }
    // Neither a Hosted nor an SSH Computer serves granted folders or full
    // access.
    if to_view.kind != "local" && (!bot_view.grants.is_empty() || bot_view.full_access) {
        return Err(ApiError::invalid_argument(
            "a Hosted or SSH Computer serves no granted folders or full access; revoke the Bot's access before moving it there",
        ));
    }
    // A Local target must serve the access the Bot carries. Unknown access
    // (the machine has not greeted this Space process yet) is treated as
    // unsupported, as it is for a widening update.
    if to_view.kind == "local" {
        let access = context
            .computers
            .links
            .access_capabilities(computer)
            .unwrap_or_else(|| AccessCapabilities::unsupported_for_workspace(&to_view.working_dir));
        let path_style = neha_bot::computer_access::computer_path_style(
            &to_view,
            None,
            context.computers.links.declared_path_style(computer),
        );
        if bot_view
            .grants
            .iter()
            .any(|grant| neha::folder::normalize_recorded_for(grant, path_style).is_err())
        {
            return Err(ApiError::invalid_argument(
                "the Bot's grants do not match this Computer's path style; revoke them before moving it there",
            ));
        }
        if !bot_view.grants.is_empty() && !access.grants {
            return Err(ApiError::invalid_argument(
                "this Local Computer does not support granted folders; revoke the Bot's grants before moving it there",
            ));
        }
        if bot_view.full_access && !access.full_access {
            return Err(ApiError::invalid_argument(
                "this Local Computer does not support full access; turn the Bot's full access off before moving it there",
            ));
        }
    }

    let mut moved = bot_view;
    moved.usage = bot_usage_for_caller(context, account.id, moved.id).await?;
    moved.computer = computer;
    let (visible_folder, access) = {
        let state = context
            .core
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        (
            workspace_folder_visible(&state, computer),
            moved
                .access
                .clone()
                .normalized(|user| state.users.contains_key(&user)),
        )
    };
    moved.access = access;
    if !visible_folder {
        moved.working_dir = None;
    }
    let result = serde_json::to_value(neha_space_api::responses::BotMoveResult {
        bot: moved,
        from: viewed_computer(
            &from_view,
            context.computers.runtime,
            context.computers.links,
            context.computers.ssh,
            context.computers.worker.map(AsRef::as_ref),
            context.computers.compute_meter,
        ),
        to: viewed_computer(
            &to_view,
            context.computers.runtime,
            context.computers.links,
            context.computers.ssh,
            context.computers.worker.map(AsRef::as_ref),
            context.computers.compute_meter,
        ),
    })
    .map_err(json_error)?;
    let draft = EventDraft::new(
        EventKind::BotMoved,
        Author::User(account.id),
        json!({"bot": bot, "from": from_view.id, "to": computer}),
    );
    let appended = append(
        context.core.store,
        account.id,
        command_id,
        fingerprint,
        vec![draft],
        Some(result.clone()),
        None,
    )
    .await?;
    if appended.existing {
        return recorded_outcome(context.core.store, command_id).await;
    }
    // The Wake names the Chat and the Computer, not the Bot's current home: a
    // Wake left on the old Computer would resume the Chat on a Desktop this Bot
    // no longer works on. The old Computer keeps its seat only while another
    // Bot's Wake still needs it.
    if let Some(worker) = context.computers.worker.map(AsRef::as_ref) {
        worker.clear_deferred_wakes_for_bot(bot);
    }
    if from_last && from_view.kind == "hosted" && !from_view.space {
        note_bot_unassigned(context, from_view.id).await;
    }
    let to_hosted = to_view.kind == "hosted";
    note_bot_assigned(
        &context.workspace(),
        to_view.id,
        to_hosted,
        to_hosted && !to_view.space,
    )
    .await;

    // A watch on the old Computer ends with the move: the Bot's screen is on
    // its new Computer now, whatever a client's list of Computers says. The
    // screen's guards stay held from the end through the record of what the
    // end does: a claim, a release, or another wait transition of the screen
    // the Bot left is ordered before or after the whole move.
    #[cfg(any(test, feature = "test-support"))]
    context.computers.screens.pause_move(bot).await;
    let guards = context
        .computers
        .screens
        .lock_controls_for_bot(bot)
        .await
        .map_err(|_| ApiError::internal("state lock"))?;
    let ended = context.computers.screens.close_for_bot_locked(bot);
    for screen in &ended.sessions {
        if let Some(channel) = context.computers.links.channel(screen.computer) {
            channel.close_screen(&screen.session);
        }
    }
    // A run of the Bot that stood aside for the screen it left resumes too:
    // the screen it waited for belongs to the old Computer now. The end of the
    // control and that resume are recorded together, so a restart reads the
    // same state, and the record names the move as what ended it.
    let resumed = match &ended.control {
        Some(control) => {
            crate::screens::control_resume_drafts(context.core.state, control.computer, bot)
                .map_err(store_error)?
        }
        None => Vec::new(),
    };
    let mut queued = crate::screens::control::resumed_bots(&resumed);
    if !queued.contains(&bot) {
        queued.push(bot);
    }
    let mut drafts = Vec::new();
    if let Some(control) = &ended.control {
        drafts.push(crate::screens::control::control_moved_draft(control, bot));
    }
    drafts.extend(resumed);
    // The move and the control changes it caused are returned together, in
    // record order: the command surface broadcasts the list, so a subscriber
    // never meets the later control events before the move and advances its
    // cursor past it.
    let mut events = appended.events;
    if !drafts.is_empty() {
        let recorded = append(
            context.core.store,
            account.id,
            Id::new(),
            format!("screen.control:move:{bot}"),
            drafts,
            None,
            None,
        )
        .await?;
        events.extend(recorded.events);
        events.sort_by_key(|event| event.seq);
    }
    // The record holds the end this move caused, so the Computer hears the
    // generation that end left on its screen.
    if let Some(control) = &ended.control {
        crate::screens::control::notify_control_moved(
            context.computers.links,
            context.core.state,
            control,
            bot,
            None,
        );
    }
    let committed = events.last().map(|event| event.seq);
    drop(guards);
    // Background processes keep running on the old Computer after the Bot's
    // record moves. End them there before the move's new work starts: a
    // process left behind would keep editing the machine the Bot no longer
    // works on.
    context.cleanup.bot_on_computer(bot, from_view.id).await;

    Ok(Outcome {
        committed,
        result,
        // Wakes the Bot's pump: runs that were waiting for the old Computer
        // can start now, and one that stood aside for its old screen resumes.
        queued,
        events,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::fixtures::TestSpace;

    /// Moving a Bot off a Desktop drops the Wakes that Desktop held for it, and
    /// keeps every other Bot's Wake and the place it holds.
    #[tokio::test]
    async fn a_move_clears_only_the_moved_bots_wakes() {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let from = Id::new();
        let to = Id::new();
        let bot = Id::new();
        let other_bot = Id::new();
        space
            .record(
                Id::new(),
                "move-clears-wakes",
                vec![
                    EventDraft::new(
                        EventKind::UserJoined,
                        Author::User(owner),
                        json!({"display_name": "Ada", "is_admin": true}),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": from,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ComputerCreated,
                        Author::User(owner),
                        json!({
                            "computer": to,
                            "owner": owner,
                            "kind": "hosted",
                            "workspace": "/tmp/workspace",
                            "sharing": "shared",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": from,
                            "chat": Id::new(),
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": other_bot,
                            "owner": owner,
                            "name": "Writer",
                            "computer": from,
                            "chat": Id::new(),
                        }),
                    ),
                ],
                json!({}),
            )
            .await;
        let worker = crate::workers::WorkerRuntime::new(crate::workers::WorkerConfig::for_test(
            "http://127.0.0.1:9",
            "secret",
            false,
            std::time::Duration::from_secs(1),
        ))
        .unwrap();
        let seat = |computer: Id, bot_id: Id| crate::workers::DeferredComputerWake {
            computer,
            chat_id: Id::new(),
            bot_id,
            acting_user_id: owner,
            origin_message_id: Id::new(),
            thread_id: None,
            locale: None,
            session_time_zone: None,
            yielded_run_id: Id::new(),
            created_at: std::time::Instant::now(),
        };
        worker.set_background_wake_for_test(
            from,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        );
        worker.set_background_wake_for_test(
            to,
            std::time::Instant::now() + std::time::Duration::from_secs(60),
        );
        worker.set_deferred_wake_for_test(seat(from, bot));
        worker.set_deferred_wake_for_test(seat(from, other_bot));
        worker.set_deferred_wake_for_test(seat(to, bot));

        let account = Account {
            id: owner,
            ..crate::commands::fixtures::account(true)
        };
        bot_move(
            &space.context_with_worker(&worker).bots_env(),
            &account,
            Id::new(),
            "move-bot".to_owned(),
            bot,
            to,
        )
        .await
        .expect("the move is accepted");

        assert!(
            worker.has_background_wake(from),
            "another Bot's Wake still needs the old Desktop"
        );
        let remaining = worker.take_deferred_wakes(from, std::time::Instant::now());
        assert_eq!(remaining.len(), 1);
        assert_eq!(
            remaining[0].bot_id, other_bot,
            "only the moved Bot's Wake goes"
        );
        assert!(
            !worker.has_deferred_wakes(to),
            "a Wake on the new Desktop for the moved Bot also names the old home"
        );
        assert!(
            !worker.has_background_wake(to),
            "and its seat goes with the last Wake"
        );
    }
}
