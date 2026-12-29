//! Trusted disposal of the local resources a delegated Member leaves behind.

use std::collections::HashSet;
use std::sync::Arc;

use neha::id::Id;
use neha::record::{
    Author, EventDraft, EventKind, PageAccess, PagePublicLinkRevoked, PageTransferred, TaskState,
    TaskStateChanged, TaskUpdated, UserRemoved,
};
use neha::time::Timestamp;
use serde_json::json;

use crate::commands::plane::CommandPlane;
use crate::error::{ApiError, identity_error};
use crate::identity::Account;
use neha_bot::run::RunDeps;
use neha_record::state::HasGrants;

use super::{
    CommandContext, append, append_with_secrets,
    computers::{computer_delete_for_member_leave, computer_revoke},
    mcp::mcp_remove,
    page::page_delete,
    providers::provider_remove,
    stop_end_events, store_error,
    vault::vault_remove,
};
use crate::commands::automation::remove as automation_remove;
use crate::commands::bots::bot_delete_inner;

#[cfg(feature = "test-support")]
type TestPause = (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
);

#[cfg(feature = "test-support")]
static LEAVE_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, TestPause>>> =
    std::sync::Mutex::new(None);

#[cfg(feature = "test-support")]
static LEAVE_COMPUTER_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, TestPause>>> =
    std::sync::Mutex::new(None);

#[cfg(feature = "test-support")]
static PAGE_TRANSFER_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, TestPause>>> =
    std::sync::Mutex::new(None);

#[cfg(feature = "test-support")]
#[allow(dead_code)]
pub(crate) fn pause_member_leave_for_test(
    account: Id,
) -> (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
) {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    LEAVE_PAUSES
        .lock()
        .expect("leave pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(account, pause.clone());
    pause
}

#[cfg(feature = "test-support")]
static CLAIM_RELEASE_PAUSES: std::sync::Mutex<Option<std::collections::HashMap<Id, TestPause>>> =
    std::sync::Mutex::new(None);

/// Pauses a departure or a freeze after it read the Task claims it may
/// release and before it takes the Bots' locks; returns (reached, release).
///
/// A test lets a claim settle in that window, then checks that the release
/// re-verified the binding instead of resetting the settled Task.
#[cfg(feature = "test-support")]
pub(crate) fn pause_claim_release_for_test(account: Id) -> TestPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    CLAIM_RELEASE_PAUSES
        .lock()
        .expect("claim release pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(account, pause.clone());
    pause
}

#[cfg(feature = "test-support")]
async fn pause_claim_release(account: Id) {
    let pause = CLAIM_RELEASE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&account)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

#[cfg(feature = "test-support")]
async fn pause_member_leave(account: Id) {
    let pause = LEAVE_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&account)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

#[cfg(feature = "test-support")]
pub(crate) fn pause_member_leave_computers_for_test(account: Id) -> TestPause {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    LEAVE_COMPUTER_PAUSES
        .lock()
        .expect("leave computer pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(account, pause.clone());
    pause
}

#[cfg(feature = "test-support")]
async fn pause_member_leave_computers(account: Id) {
    let pause = LEAVE_COMPUTER_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&account)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

#[cfg(feature = "test-support")]
#[allow(dead_code)]
pub(crate) fn pause_page_transfer_for_test(
    account: Id,
) -> (
    std::sync::Arc<tokio::sync::Notify>,
    std::sync::Arc<tokio::sync::Notify>,
) {
    let pause = (
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(tokio::sync::Notify::new()),
    );
    PAGE_TRANSFER_PAUSES
        .lock()
        .expect("Page transfer pauses")
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(account, pause.clone());
    pause
}

#[cfg(feature = "test-support")]
async fn pause_page_transfer(account: Id) {
    let pause = PAGE_TRANSFER_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&account)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// Disposes of one delegated Member's resources without pretending the hosting
/// layer is a Space caller. Each command is authored by the Member whose
/// resource it removes; the final `UserRemoved` event transfers Pages and
/// Groups according to the Space contract.
pub(crate) async fn remove(
    plane: &CommandPlane,
    run_deps: &Arc<RunDeps>,
    subject: &str,
    generation: i64,
) -> Result<(), ApiError> {
    let Some(account) = plane
        .identity
        .delegated_account(crate::seam::DELEGATED_ISSUER, subject)
        .await
        .map_err(identity_error)?
    else {
        return Ok(());
    };
    remove_account(plane, run_deps, &account, generation).await
}

pub(crate) async fn remove_account(
    plane: &CommandPlane,
    run_deps: &Arc<RunDeps>,
    account: &Account,
    generation: i64,
) -> Result<(), ApiError> {
    // Departure cleanup reaches here from a hosting background task as well
    // as from an HTTP request; a spawn does not inherit task-locals, so the
    // disposal enters its own command root.
    crate::commands::command_root(remove_account_inner(plane, run_deps, account, generation)).await
}

async fn remove_account_inner(
    plane: &CommandPlane,
    run_deps: &Arc<RunDeps>,
    account: &Account,
    generation: i64,
) -> Result<(), ApiError> {
    let context = plane
        .context_builder(Id::new())
        .run_wake(Some(Arc::clone(run_deps)))
        .build();
    let exists = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .users
        .contains_key(&account.id);
    if !exists {
        return Ok(());
    }
    // Take the role lock for the whole disposal. A concurrent transfer would
    // otherwise make the captured Owner stale and the final UserRemoved
    // unreplayable, or let this cleanup dispose the new Owner's resources.
    let _roles = context.locks().roles().await;
    let owner = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .users
        .values()
        .find(|user| user.role.owns())
        .map(|user| user.id)
        .ok_or_else(|| ApiError::internal("the Space has no Owner"))?;
    if owner == account.id {
        return Err(ApiError::forbidden("the Space Owner cannot leave"));
    }

    // The containers where the Member loses Post when they leave: a bound Task
    // they own there would become permanently unclaimable, so stopping its
    // claim cancels it instead of releasing it to Ready.
    let orphan_containers = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        crate::space_backend::departure_orphan_task_containers(&state, account.id)
    };
    // Stop every Run that acts for the departing Member or runs on one of
    // their Bots before any resource cleanup can yield to another operation.
    let mut stopped_work =
        stop_member_runs(&context, account.id, generation, &orphan_containers).await?;
    // Background processes the Member started can outlive their Run and even
    // live on another Member's Bot, so stop them by acting User before any
    // resource they write to is disposed.
    crate::commands::cleanup::background_cleanup(&context)
        .acting_user(account.id)
        .await;
    // A departing Member cannot be woken later when a queued Hosted Computer
    // comes online: release every background wake they left behind now.
    if let Some(worker) = context.worker() {
        worker.clear_deferred_wakes_for_user(account.id);
    }
    #[cfg(feature = "test-support")]
    pause_member_leave(account.id).await;

    let automations = owned_work(&context, account.id)?;
    for work in automations {
        automation_remove(
            &context.automation_env(),
            account,
            command("standing", account.id, work, generation),
            fingerprint("standing", account.id, work, generation),
            work,
        )
        .await?;
    }

    // Delete strictly private solo Standalone Boards first so their active
    // Runs stop before we scan and delete private Pages (preventing a shared
    // Bot running on a solo Board from saving a Board Page mid-leave that
    // would otherwise be transferred to the Space Owner).
    let solo_boards: std::collections::BTreeSet<Id> = solo_standalone_boards(&context, account.id)?
        .into_iter()
        .collect();
    for board in &solo_boards {
        let outcome = super::board::board_delete(
            &context.board_env(),
            account,
            command("board", account.id, *board, generation),
            fingerprint("board", account.id, *board, generation),
            *board,
        )
        .await?;
        for bot in outcome.queued {
            plane.runs.enqueue_deps(run_deps, bot);
        }
    }

    // Pages move before their author Bot is deleted: Bot deletion removes its
    // editable Pages, while a transferred read-only archive survives.
    for page in private_pages(&context, account.id, &solo_boards).await? {
        page_delete(
            &context.page_env(),
            account,
            command("page", account.id, page, generation),
            fingerprint("page", account.id, page, generation),
            page,
        )
        .await?;
    }
    {
        // Page sharing takes this same lock. Re-read every Page the departing
        // Member owns under it: a Page that became private (or was archived
        // read-only by another Member's Bot deletion) after the snapshot above
        // still closes its anonymous public snapshot and leaves no link row
        // behind. A transferable shared Page also records its transfer here.
        #[cfg(feature = "test-support")]
        pause_page_transfer(account.id).await;
        let _library = context.locks().library().await;
        for page in departure_pages(&context, account.id, &solo_boards).await? {
            let link = context
                .store()
                .reader()
                .page_public_link(page.id)
                .await
                .map_err(store_error)?;
            if let Some(link) = &link {
                // Close the anonymous assets before recording the revocation
                // or transfer. The library lock is already held, so this
                // helper performs no recursive command or lock acquisition.
                super::public_links::delete_public_link_assets(
                    context.blobs(),
                    context.secrets(),
                    page.id,
                    &link.token_hash,
                )
                .await?;
            }
            let revoked = link
                .map(|link| {
                    serde_json::to_value(PagePublicLinkRevoked {
                        page: page.id,
                        token_hash: link.token_hash,
                    })
                    .map(|data| {
                        EventDraft::new(
                            EventKind::PagePublicLinkRevoked,
                            Author::User(account.id),
                            data,
                        )
                    })
                    .map_err(super::json_error)
                })
                .transpose()?;
            if page.transfer {
                let mut drafts = Vec::new();
                if let Some(revoked) = revoked {
                    drafts.push(revoked);
                }
                drafts.push(EventDraft::new(
                    EventKind::PageTransferred,
                    Author::User(account.id),
                    serde_json::to_value(PageTransferred {
                        page: page.id,
                        from: account.id,
                        to: owner,
                        access: page.access,
                    })
                    .map_err(super::json_error)?,
                ));
                append(
                    context.store(),
                    account.id,
                    command("page-transfer", account.id, page.id, generation),
                    fingerprint("page-transfer", account.id, page.id, generation),
                    drafts,
                    Some(json!({"page": page.id, "from": account.id, "to": owner})),
                    None,
                )
                .await?;
            } else if let Some(revoked) = revoked {
                // A private or read-only archive transfers through `UserRemoved`
                // (or disappears with it), but its public link ends first.
                append(
                    context.store(),
                    account.id,
                    command("public-link-revoke", account.id, page.id, generation),
                    fingerprint("public-link-revoke", account.id, page.id, generation),
                    vec![revoked],
                    Some(json!({"page": page.id, "user": account.id, "revoked": true})),
                    None,
                )
                .await?;
            }
        }
    }

    notify_affected_creators(&context, account.id, generation).await?;
    let bots = owned_bots(&context, account.id)?;
    for bot in bots {
        let outcome = bot_delete_inner(
            &context.bots_env(),
            account,
            command("bot", account.id, bot, generation),
            fingerprint("bot", account.id, bot, generation),
            bot,
            None,
        )
        .await?;
        for bot in outcome.queued {
            plane.runs.enqueue_deps(run_deps, bot);
        }
    }

    #[cfg(feature = "test-support")]
    pause_member_leave_computers(account.id).await;

    for computer in owned_computers(&context, account.id)? {
        let kind = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .computers
            .get(&computer)
            .map(|view| view.kind.clone())
            .ok_or_else(|| ApiError::internal("a Computer vanished during leave"))?;
        if kind == "local" {
            computer_revoke(&context.computers_env(), account, computer).await?;
        } else {
            computer_delete_for_member_leave(
                &context.computers_env(),
                account,
                command("computer", account.id, computer, generation),
                fingerprint("computer", account.id, computer, generation),
                computer,
            )
            .await?;
        }
    }

    for entry in owned_vault_entries(&context, account.id)? {
        vault_remove(
            &context.vault_env(),
            account,
            command("vault", account.id, entry, generation),
            fingerprint("vault", account.id, entry, generation),
            entry,
        )
        .await?;
    }

    for server_id in personal_mcp_servers(&context, account.id)? {
        mcp_remove(
            &context.mcp_env(),
            account,
            command("mcp", account.id, server_id, generation),
            fingerprint("mcp", account.id, server_id, generation),
            server_id,
        )
        .await?;
    }

    // Personal Providers belong solely to the departing Member. Removing each
    // Provider deletes its API key atomically; historical usage_records stay.
    for provider_id in personal_providers(&context, account.id)? {
        provider_remove(
            &context.providers_env(),
            account,
            command("personal-provider", account.id, provider_id, generation),
            fingerprint("personal-provider", account.id, provider_id, generation),
            provider_id,
        )
        .await?;
    }

    // A Space MCP server survives, but the departing Member's personal
    // credential slot leaves atomically with `UserRemoved`.
    let servers = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .mcps
        .iter()
        .map(|server| server.server)
        .collect::<Vec<_>>();
    let mut secret_writes = Vec::new();
    for server_id in servers {
        secret_writes.extend(
            context
                .secrets()
                .delete_mcp_credential_writes(server_id, Some(account.id))
                .map_err(|_| ApiError::internal("an MCP credential slot could not be removed"))?,
        );
    }

    // Rules the departing Member made, and rules naming their Local Computer,
    // can never match once `UserRemoved` clears both the User and the Computer
    // roster. Take the approvals lock before the group locks: it ranks above
    // them, and the removals must travel in the UserRemoved append.
    let _decisions = context.locks().approvals().await;
    let rule_drafts = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let local_computers: HashSet<Id> = state
            .computers
            .values()
            .filter(|computer| computer.owner == account.id && computer.kind == "local")
            .map(|computer| computer.id)
            .collect();
        state
            .rules
            .iter()
            .filter(|rule| {
                rule.user == account.id
                    || rule
                        .computer
                        .is_some_and(|computer| local_computers.contains(&computer))
                    || rule
                        .app_computer
                        .is_some_and(|computer| local_computers.contains(&computer))
            })
            .map(|rule| {
                EventDraft::new(
                    EventKind::RuleRemoved,
                    Author::User(account.id),
                    json!({"rule": rule.rule, "bot": rule.bot, "user": account.id}),
                )
                .acting(account.id)
            })
            .collect::<Vec<_>>()
    };
    let draft = EventDraft::new(
        EventKind::UserRemoved,
        Author::User(account.id),
        serde_json::to_value(UserRemoved {
            user: account.id,
            owner,
        })
        .map_err(super::json_error)?,
    );
    // The UserRemoved projection may delete a Group whose last User left and
    // revokes the departing User's standalone Board Grants, even when another
    // Member's cleanup is writing a departure notice or a Board manager is
    // changing the same Board. Take every container lock so both orders
    // replay: either the notice precedes the deletion or it is skipped after
    // it, and a Board Grant is never granted back after the revocation.
    let mut containers = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .groups
            .keys()
            .copied()
            .chain(
                state
                    .boards
                    .values()
                    .filter(|board| board.standalone)
                    .map(|board| board.board),
            )
            .collect::<Vec<_>>()
    };
    containers.sort_unstable();
    containers.dedup();
    let _groups = context.locks().groups().lock_many(&containers).await;
    // A Board scheduler can still claim a Waiting/Ready Task the departing
    // Member owns after the first stop: UserRemoved is not recorded yet, so
    // the owner still has Post. Holding every container lock blocks a new
    // claim, and this second stop cancels any claim that landed in between.
    // Groups rank before the stop's Admit and Gate locks, so the order holds;
    // a second stop with no new Run or claim writes nothing.
    let final_orphan_containers = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        crate::space_backend::departure_orphan_task_containers(&state, account.id)
    };
    stopped_work.extend(
        stop_member_runs(&context, account.id, generation, &final_orphan_containers).await?,
    );
    // Waiting/Ready Tasks the departing Member owns in a container they will
    // lose Post permission in would stay permanently unclaimable. Bound claims
    // were already canceled by the stop transaction; recompute the current
    // pending Tasks and cancel them in the same commit, before UserRemoved
    // drops their roles; never hand them to someone else.
    let task_drafts = pending_departing_task_drafts(&context, account.id).await?;
    let had_secret_writes = !secret_writes.is_empty();
    let mut drafts = Vec::with_capacity(1 + rule_drafts.len() + task_drafts.len());
    drafts.extend(rule_drafts);
    drafts.extend(task_drafts);
    drafts.push(draft);
    let appended = append_with_secrets(
        context.store(),
        account.id,
        command("membership", account.id, account.id, generation),
        fingerprint("membership", account.id, account.id, generation),
        drafts,
        Some(json!({"user": account.id, "left": true})),
        secret_writes,
    )
    .await?;
    if !appended.existing && had_secret_writes {
        context.mcp_tools().invalidate();
    }
    drop(_groups);
    drop(_decisions);
    drop(_roles);
    if let Some(channels) = &plane.channels {
        channels.forget_user_locale(account.id).await;
    }
    for bot in schedule_stopped_work(&context, stopped_work).await {
        plane.runs.enqueue_deps(run_deps, bot);
    }
    Ok(())
}

fn command(kind: &str, account: Id, resource: Id, generation: i64) -> Id {
    Id::from_deterministic(
        0,
        &[
            b"member-leave",
            kind.as_bytes(),
            account.as_uuid().as_bytes(),
            resource.as_uuid().as_bytes(),
            &generation.to_be_bytes(),
        ],
    )
}

fn fingerprint(kind: &str, account: Id, resource: Id, generation: i64) -> String {
    format!("member-leave:{kind}:{account}:{resource}:{generation}")
}

fn owned_work(context: &CommandContext<'_>, account: Id) -> Result<Vec<Id>, ApiError> {
    let mut work = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .automation
        .values()
        .filter(|work| work.creator == account)
        .map(|work| work.work)
        .collect::<Vec<_>>();
    work.sort_unstable();
    Ok(work)
}

/// Builds the canceling drafts for the departing Member's still-`Waiting` or
/// `Ready` Tasks in containers whose Post permission they lose when they leave.
///
/// Bound claims in those containers were already canceled by the stop
/// transaction, so filtering on current state skips them and no Task records
/// two cancellations. Recomputing the current Tasks here also catches one
/// created or released to `Ready` after the stop ran.
async fn pending_departing_task_drafts(
    context: &CommandContext<'_>,
    account: Id,
) -> Result<Vec<EventDraft>, ApiError> {
    let containers = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        crate::space_backend::departure_orphan_task_containers(&state, account)
    };
    if containers.is_empty() {
        return Ok(Vec::new());
    }
    let mut groups: Vec<Id> = containers.iter().copied().collect();
    groups.sort_unstable();
    let tasks = context
        .store()
        .reader()
        .tasks_for_groups(&groups, false)
        .await
        .map_err(store_error)?;
    let mut orphan_tasks: Vec<_> = tasks
        .into_iter()
        .filter(|task| {
            crate::space_backend::departure_task_is_pending_orphan(task, &containers, account)
        })
        .collect();
    orphan_tasks.sort_by_key(|task| task.task);
    let mut drafts = Vec::with_capacity(orphan_tasks.len() * 2);
    for task in orphan_tasks {
        drafts.extend(cancel_task_drafts(account, task.task, task.owner)?);
    }
    Ok(drafts)
}

/// The two drafts that clear one departing Task's assignee and cancel it. The
/// stop transaction and the membership commit both emit this shape.
fn cancel_task_drafts(account: Id, task: Id, owner: Id) -> Result<Vec<EventDraft>, ApiError> {
    Ok(vec![
        EventDraft::new(
            EventKind::TaskUpdated,
            Author::User(account),
            serde_json::to_value(TaskUpdated {
                task,
                title: None,
                clear_title: None,
                assignee: None,
                clear_assignee: Some(true),
                tags: None,
                needs: None,
            })
            .map_err(super::json_error)?,
        ),
        EventDraft::new(
            EventKind::TaskStateChanged,
            Author::User(account),
            serde_json::to_value(TaskStateChanged {
                task,
                state: TaskState::Canceled,
                run: None,
                bot: None,
                by: owner,
                reason: Some("owner left the Space".to_owned()),
            })
            .map_err(super::json_error)?,
        ),
    ])
}

fn owned_bots(context: &CommandContext<'_>, account: Id) -> Result<Vec<Id>, ApiError> {
    let mut bots = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .bots
        .values()
        .filter(|bot| bot.owner == account)
        .map(|bot| bot.id)
        .collect::<Vec<_>>();
    bots.sort_unstable();
    Ok(bots)
}

fn owned_computers(context: &CommandContext<'_>, account: Id) -> Result<Vec<Id>, ApiError> {
    let mut computers = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .computers
        .values()
        .filter(|computer| computer.owner == account)
        .map(|computer| computer.id)
        .collect::<Vec<_>>();
    computers.sort_unstable();
    Ok(computers)
}

fn owned_vault_entries(context: &CommandContext<'_>, account: Id) -> Result<Vec<Id>, ApiError> {
    let entries = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .vault
        .iter()
        .filter(|entry| entry.owner == account)
        .map(|entry| entry.entry)
        .collect::<Vec<_>>();
    Ok(entries)
}

fn personal_mcp_servers(context: &CommandContext<'_>, account: Id) -> Result<Vec<Id>, ApiError> {
    let servers = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .mcps
        .iter()
        .filter(|server| {
            server.scope == neha::record::McpScope::User && server.user == Some(account)
        })
        .map(|server| server.server)
        .collect::<Vec<_>>();
    Ok(servers)
}

fn personal_providers(context: &CommandContext<'_>, account: Id) -> Result<Vec<Id>, ApiError> {
    let mut providers: Vec<Id> = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .providers
        .values()
        .filter(|provider| provider.owner == Some(account))
        .map(|provider| provider.id)
        .collect();
    providers.sort_unstable();
    Ok(providers)
}

fn is_solo_standalone_board(state: &neha_record::state::State, board: Id, account: Id) -> bool {
    state
        .boards
        .get(&board)
        .is_some_and(|view| view.standalone && view.owner == account && !view.grants().is_shared())
}

fn is_private_page_for_departure(
    state: &neha_record::state::State,
    owner: Id,
    access: &PageAccess,
    source_chat: Id,
    account: Id,
    deleted_solo_boards: &std::collections::BTreeSet<Id>,
) -> bool {
    owner == account
        && (*access == PageAccess::OwnerOnly
            || (*access == PageAccess::Board
                && (deleted_solo_boards.contains(&source_chat)
                    || is_solo_standalone_board(state, source_chat, account))))
}

fn solo_standalone_boards(context: &CommandContext<'_>, account: Id) -> Result<Vec<Id>, ApiError> {
    let mut boards: Vec<Id> = context
        .state()
        .read()
        .map_err(|_| ApiError::internal("state lock"))?
        .boards
        .values()
        .filter(|board| board.standalone && board.owner == account && !board.grants().is_shared())
        .map(|board| board.board)
        .collect();
    boards.sort_unstable();
    Ok(boards)
}

/// Reads every Page `account` owns in bounded keyset windows and maps each
/// Page through the live state, dropping rows the mapper declines.
async fn owned_pages<T>(
    context: &CommandContext<'_>,
    account: Id,
    mut map: impl FnMut(&neha_record::state::State, neha::surface::PageView) -> Option<T>,
) -> Result<Vec<T>, ApiError> {
    let reader = context.store().reader();
    let mut items = Vec::new();
    let mut after = None;
    loop {
        let window = reader
            .pages_by_owner_page(account, after, neha_record::store::read::READ_BATCH_ROWS)
            .await
            .map_err(store_error)?;
        if !window.pages.is_empty() {
            let state = context
                .state()
                .read()
                .map_err(|_| ApiError::internal("state lock"))?;
            for page in window.pages {
                if let Some(item) = map(&state, page) {
                    items.push(item);
                }
            }
        }
        match window.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    Ok(items)
}

async fn private_pages(
    context: &CommandContext<'_>,
    account: Id,
    deleted_solo_boards: &std::collections::BTreeSet<Id>,
) -> Result<Vec<Id>, ApiError> {
    owned_pages(context, account, |state, page| {
        is_private_page_for_departure(
            state,
            page.owner,
            &page.access,
            page.chat,
            account,
            deleted_solo_boards,
        )
        .then_some(page.id)
    })
    .await
}

/// One Page the departing Member still owns when the transfer lock is held.
struct DeparturePage {
    id: Id,
    access: PageAccess,
    /// Whether the Page is still an editable shared Page that transfers
    /// explicitly. A read-only archive or a private Page only revokes its
    /// public link before `UserRemoved` settles its ownership.
    transfer: bool,
}

/// Reads every Page owned by `account` under the library lock, with the
/// current access and read-only state splitting explicit transfers from
/// Pages that only need their public link closed. Pages are read in bounded
/// keyset batches so a large owner never issues one unbounded query.
async fn departure_pages(
    context: &CommandContext<'_>,
    account: Id,
    deleted_solo_boards: &std::collections::BTreeSet<Id>,
) -> Result<Vec<DeparturePage>, ApiError> {
    owned_pages(context, account, |state, page| {
        (page.owner == account).then(|| {
            let private = is_private_page_for_departure(
                state,
                page.owner,
                &page.access,
                page.chat,
                account,
                deleted_solo_boards,
            );
            DeparturePage {
                id: page.id,
                access: page.access,
                transfer: !private && !page.read_only,
            }
        })
    })
    .await
}

/// Tells each other Member whose Automation ran on a deleted Bot that it
/// stopped. The notice names no Bot, Page, or Automation title.
pub(crate) async fn notify_affected_creators(
    context: &CommandContext<'_>,
    account: Id,
    generation: i64,
) -> Result<(), ApiError> {
    let notices = affected_work_by_others(context, account)?;
    // A Bot owner may also own a Group that was already deleted. Its Automations
    // are already invisible and no Message may be appended to that dead
    // Conversation: a committed event that cannot replay corrupts the Space.
    let conversations: Vec<Id> = notices.iter().map(|notice| notice.conversation).collect();
    if conversations.is_empty() {
        return Ok(());
    }
    // Group deletion takes the same Group lock, so the existence check and the
    // append below cannot interleave with it.
    let _groups = context.locks().groups().lock_many(&conversations).await;
    let notices = affected_work_by_others(context, account)?;
    let draft_groups = affected_work_drafts(
        context.core(),
        &notices,
        "its Bot's owner left this Space",
        false,
    )?;
    for (notice, drafts) in notices.into_iter().zip(draft_groups) {
        append(
            context.store(),
            account,
            command("notice", account, notice.work, generation),
            fingerprint("notice", account, notice.work, generation),
            drafts,
            Some(json!({"work": notice.work, "creator": notice.creator})),
            None,
        )
        .await?;
    }
    Ok(())
}

pub(crate) struct AffectedWork {
    pub(crate) work: Id,
    pub(crate) bot: Id,
    pub(crate) creator: Id,
    pub(crate) conversation: Id,
}

pub(crate) fn affected_work_by_others_for_bot(
    context: &crate::commands::Core<'_>,
    account: Id,
    bot: Id,
) -> Result<Vec<AffectedWork>, ApiError> {
    let state = context
        .state
        .read()
        .map_err(|_| ApiError::internal("state lock"))?;
    let mut work = state
        .automation
        .values()
        .filter(|work| work.creator != account && work.bot == bot)
        .map(|work| AffectedWork {
            work: work.work,
            bot: work.bot,
            creator: work.creator,
            conversation: work.conversation,
        })
        .collect::<Vec<_>>();
    work.sort_by_key(|work| work.work);
    Ok(work)
}

pub(crate) fn affected_work_by_others(
    context: &CommandContext<'_>,
    account: Id,
) -> Result<Vec<AffectedWork>, ApiError> {
    let owned = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        state
            .bots
            .values()
            .filter(|bot| bot.owner == account)
            .map(|bot| bot.id)
            .collect::<Vec<_>>()
    };
    let mut work = owned
        .into_iter()
        .map(|bot| affected_work_by_others_for_bot(context.core(), account, bot))
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
    work.sort_by_key(|work| work.work);
    work.dedup_by_key(|work| work.work);
    Ok(work)
}

/// Builds each creator's notice while the caller holds the Conversation locks.
/// The drafts can travel in the Bot's deletion append, so a committed delete
/// cannot lose its notices to a later failed write.
pub(crate) fn affected_work_drafts(
    context: &crate::commands::Core<'_>,
    notices: &[AffectedWork],
    reason: &str,
    include_surviving_groups: bool,
) -> Result<Vec<Vec<EventDraft>>, ApiError> {
    let groups = {
        let state = context
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        notices
            .iter()
            .filter(|notice| {
                state.groups.contains_key(&notice.conversation)
                    && (include_surviving_groups
                        || state.can_act_in_conversation(
                            notice.conversation,
                            notice.bot,
                            notice.creator,
                        ))
            })
            .map(|notice| notice.work)
            .collect::<std::collections::HashSet<_>>()
    };
    notices
        .iter()
        .map(|notice| {
            let mut drafts = vec![
                EventDraft::new(
                    EventKind::AutomationStopped,
                    Author::Bot(notice.bot),
                    json!({
                        "work": notice.work,
                        "bot": notice.bot,
                        "creator": notice.creator,
                        "conversation": notice.conversation,
                    }),
                )
                .acting(notice.creator),
            ];
            if groups.contains(&notice.work) {
                drafts.push(
                    EventDraft::new(
                        EventKind::MessageAdded,
                        Author::Bot(notice.bot),
                        json!({
                            "message": Id::new(),
                            "chat": notice.conversation,
                            "text": format!("An Automation you created stopped because {reason}."),
                            "mentions": [],
                            "all_bots": false,
                        }),
                    )
                    .acting(notice.creator),
                );
            }
            Ok(drafts)
        })
        .collect()
}

/// Containers whose Tasks were returned to Ready and Bots whose Queued Main
/// Runs were cancelled while stopping an Account's work.
#[derive(Default)]
struct StoppedWork {
    released_containers: Vec<Id>,
    freed_bots: Vec<Id>,
}

impl StoppedWork {
    fn extend(&mut self, other: Self) {
        self.released_containers.extend(other.released_containers);
        self.freed_bots.extend(other.freed_bots);
    }
}

async fn schedule_stopped_work(context: &CommandContext<'_>, mut work: StoppedWork) -> Vec<Id> {
    work.released_containers.sort_unstable();
    work.released_containers.dedup();
    work.freed_bots.sort_unstable();
    work.freed_bots.dedup();
    let mut queued = Vec::new();
    for container in work.released_containers {
        if let Ok(extra) = crate::commands::schedule_container(
            context.store(),
            context.state(),
            context.locks().groups(),
            context.runs(),
            container,
            context.config().limits.max_concurrent_runs_per_bot,
        )
        .await
        {
            queued.extend(extra);
        }
    }
    queued.extend(
        crate::commands::board::schedule_freed_bots(context.core(), &work.freed_bots).await,
    );
    queued
}

async fn stop_member_runs(
    context: &CommandContext<'_>,
    account: Id,
    generation: i64,
    orphan_containers: &HashSet<Id>,
) -> Result<StoppedWork, ApiError> {
    stop_runs(
        context,
        account,
        generation,
        b"member-leave-runs",
        "member-leave-runs",
        Some(orphan_containers),
    )
    .await
}

/// The Accounts a bound Task's claim belongs to: the User who owns the Task
/// and the User who owns the Bot that claimed it.
fn claim_accounts(
    task: &neha_record::state::TaskView,
    bot_owner: Option<Id>,
) -> impl Iterator<Item = Id> {
    std::iter::once(task.owner).chain(bot_owner)
}

/// The owner of the Bot that claimed one Task.
fn claiming_bot_owner(
    state: &neha_record::state::State,
    task: &neha_record::state::TaskView,
) -> Option<Id> {
    task.claimed_by
        .and_then(|bot| state.bots.get(&bot))
        .map(|bot| bot.owner)
}

/// Stops every Run that acts for one disabled Account or uses one of its Bots,
/// then schedules any containers whose Tasks returned to Ready or Bots whose
/// Queued Main Runs freed concurrency slots.
pub(crate) async fn stop_account_runs(
    context: &CommandContext<'_>,
    account: Id,
) -> Result<Vec<Id>, ApiError> {
    let stopped = stop_runs(
        context,
        account,
        Timestamp::now().as_microseconds(),
        b"account-freeze-runs",
        "account-freeze-runs",
        None,
    )
    .await?;
    Ok(schedule_stopped_work(context, stopped).await)
}

/// Stops every Run that acts for `account` or uses one of its Bots and releases
/// the Task claims it holds. A member leave passes the containers where the
/// Account loses Post so a bound Task it owns there is canceled in this commit
/// instead of released to Ready.
async fn stop_runs(
    context: &CommandContext<'_>,
    account: Id,
    generation: i64,
    command_seed: &[u8],
    fingerprint_prefix: &str,
    orphan_containers: Option<&HashSet<Id>>,
) -> Result<StoppedWork, ApiError> {
    // The cluster control endpoint, its retry task, and the departure cleanup
    // reach this without having entered a root. A test that calls the shared
    // entry must see it seeded before admits and gates are taken.
    #[cfg(all(debug_assertions, any(test, feature = "test-support")))]
    debug_assert!(
        crate::commands::in_lock_order_root(),
        "the Run stop path must enter a command root before taking admits"
    );
    // The Bots this stop touches: the ones with a live Run of the Account, and
    // the ones that hold a Task claim of the Account, whether the Account owns
    // the Task or only the Bot. A claim whose Run already ended has no Run to
    // stop, so the Task is released explicitly; stopping only its children
    // would let the Task settle as completed from work nobody delivered.
    // During a member leave, releasing a Task the departing Member owns in a
    // container they lose Post in cancels it rather than handing it back ready.
    let bound_tasks = context
        .store()
        .reader()
        .bound_tasks(None, None)
        .await
        .map_err(store_error)?;
    let (bots, claimed) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut bots = state
            .runs
            .values()
            .filter(|run| {
                (run.acting == account
                    || state
                        .bots
                        .get(&run.bot)
                        .is_some_and(|bot| bot.owner == account))
                    && run.status.is_active()
            })
            .map(|run| run.bot)
            .collect::<Vec<_>>();
        let claimed = bound_tasks
            .iter()
            .filter(|task| {
                crate::board::is_bound(task.state)
                    && claim_accounts(task, claiming_bot_owner(&state, task))
                        .any(|owner| owner == account)
            })
            // The binding the Task held when this stop first read it. It is
            // compared again under the gates: a claim that moved meanwhile is
            // not the one this stop decided to release.
            .map(|task| (task.task, task.active_run, task.claimed_by))
            .collect::<Vec<_>>();
        bots.extend(claimed.iter().filter_map(|(_, _, bot)| *bot));
        bots.sort_unstable();
        bots.dedup();
        (bots, claimed)
    };
    #[cfg(feature = "test-support")]
    pause_claim_release(account).await;
    if bots.is_empty() {
        return Ok(StoppedWork::default());
    }
    let mut admits = Vec::with_capacity(bots.len());
    for bot in &bots {
        admits.push(context.runs().admit(*bot).await);
    }
    let mut gates = Vec::with_capacity(bots.len());
    for bot in &bots {
        gates.push(context.runs().gate(*bot).await);
    }
    let claimed_ids: Vec<Id> = claimed.iter().map(|(task, _, _)| *task).collect();
    let fresh_tasks = context
        .store()
        .reader()
        .tasks_by_ids(&claimed_ids)
        .await
        .map_err(store_error)?;
    let (runs, released) = {
        let state = context
            .state()
            .read()
            .map_err(|_| ApiError::internal("state lock"))?;
        let mut runs = state
            .runs
            .values()
            .filter(|run| {
                (run.acting == account
                    || state
                        .bots
                        .get(&run.bot)
                        .is_some_and(|bot| bot.owner == account))
                    && bots.contains(&run.bot)
                    && run.status.is_active()
            })
            .cloned()
            .collect::<Vec<_>>();
        runs.sort_by_key(|run| run.seq);
        // Only a claim that still holds the binding this stop read is
        // released: a Task that completed, was canceled, or was claimed again
        // in the meantime keeps the state it reached.
        let released = claimed
            .iter()
            .filter_map(|(task, binding, bot)| {
                let current = fresh_tasks.get(task)?;
                (crate::board::is_bound(current.state)
                    && current.active_run == *binding
                    && current.claimed_by == *bot
                    && claim_accounts(current, claiming_bot_owner(&state, current))
                        .any(|owner| owner == account))
                .then_some((
                    *task,
                    current.group,
                    current.owner,
                    orphan_containers.is_some_and(|containers| {
                        crate::space_backend::departure_task_is_orphan(current, containers, account)
                    }),
                ))
            })
            .collect::<Vec<_>>();
        (runs, released)
    };
    if runs.is_empty() && released.is_empty() {
        return Ok(StoppedWork::default());
    }
    let mut drafts = Vec::new();
    for (task, _, owner, canceled) in &released {
        if *canceled {
            drafts.extend(cancel_task_drafts(account, *task, *owner)?);
        } else {
            drafts.push(EventDraft::new(
                EventKind::TaskStateChanged,
                Author::User(account),
                serde_json::to_value(neha::record::TaskStateChanged {
                    task: *task,
                    state: neha::record::TaskState::Ready,
                    run: None,
                    bot: None,
                    by: *owner,
                    reason: Some(
                        "the member behind the Task's claim can no longer work in the Space"
                            .to_owned(),
                    ),
                })
                .map_err(super::json_error)?,
            ));
        }
    }
    for run in &runs {
        drafts.extend(stop_end_events(context.core(), run).await?);
    }
    let mut identity = Vec::new();
    for run in &runs {
        identity.extend_from_slice(run.id.as_uuid().as_bytes());
    }
    // The key names the final set: a claim the recheck under the gates
    // dropped, or kept, is a different stop.
    let mut released_ids = released
        .iter()
        .map(|(task, _, _, _)| *task)
        .collect::<Vec<_>>();
    released_ids.sort_unstable();
    for task in &released_ids {
        identity.extend_from_slice(task.as_uuid().as_bytes());
    }
    let command = Id::from_deterministic(
        0,
        &[
            command_seed,
            account.as_uuid().as_bytes(),
            &identity,
            &generation.to_be_bytes(),
        ],
    );
    let appended = append(
        context.store(),
        account,
        command,
        format!("{fingerprint_prefix}:{account}:{generation}"),
        drafts,
        Some(json!({"user": account, "stopped": true})),
        None,
    )
    .await?;
    if !appended.existing {
        super::cleanup::release_ended_executions(
            context.runs(),
            context.screens(),
            &appended.events,
        );
        return Ok(StoppedWork {
            released_containers: released
                .iter()
                .filter(|(_, _, _, canceled)| !*canceled)
                .map(|(_, group, _, _)| *group)
                .collect(),
            freed_bots: runs
                .iter()
                .filter(|run| {
                    run.subagent.is_none() && run.status == neha_record::state::RunStatus::Queued
                })
                .map(|run| run.bot)
                .collect(),
        });
    }
    Ok(StoppedWork::default())
}
