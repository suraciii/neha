//! The routing lookup, Automation prompt lookup, and event page scans.

use super::*;

/// Reads only the projection rows needed to route one record page.
pub async fn read_routing(exec: &mut DbExec<'_>, ids: &RoutingIds) -> Result<Routing, StoreError> {
    let mut routing = Routing::default();

    for chunk in batch_chunks(exec.dialect(), &ids.runs) {
        let run_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push(
            "SELECT run_id, chat_id, acting_id, message_id, subagent_title, thread_id, computer_id \
             FROM runs WHERE ",
        )
        .where_space()
        .push("run_id ")
        .in_strings(&run_ids);
        for row in exec.fetch_all(q).await? {
            let run = required_id(row.get_str("run_id")?)?;
            let thread_id = row.get_opt_str("thread_id")?;
            routing.runs.insert(
                run,
                RunRouting {
                    chat: required_id(row.get_str("chat_id")?)?,
                    acting: required_id(row.get_str("acting_id")?)?,
                    computer: parse_id(row.get_opt_str("computer_id")?)?,
                    message: required_id(row.get_str("message_id")?)?,
                    subagent_title: row.get_opt_str("subagent_title")?,
                    thread_id: thread_id
                        .map(|text| text.parse().map_err(|_| corrupt("thread_id is not a UUID")))
                        .transpose()?,
                },
            );
        }
    }

    for chunk in batch_chunks(exec.dialect(), &ids.approvals) {
        let approval_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT approval_id, chat_id, run_id, card_json FROM approvals WHERE ")
            .where_space()
            .push("approval_id ")
            .in_strings(&approval_ids);
        for row in exec.fetch_all(q).await? {
            let approval = required_id(row.get_str("approval_id")?)?;
            let card_json = row.get_str("card_json")?;
            let view = super::detail::decode_approval_card(&card_json)?;
            routing.approvals.insert(
                approval,
                ApprovalRouting {
                    chat: required_id(row.get_str("chat_id")?)?,
                    run: required_id(row.get_str("run_id")?)?,
                    acting: view.acting,
                    computer: view.computer,
                    transfer_from: (view.tool == "transfer_file")
                        .then_some(view.transfer_from)
                        .flatten(),
                    management: view.reason == neha::record::ApprovalReason::SpaceManagement,
                    bot: view.bot,
                },
            );
        }
    }

    for chunk in batch_chunks(exec.dialect(), &ids.tasks) {
        let task_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT task_id, group_id FROM tasks WHERE ")
            .where_space()
            .push("task_id ")
            .in_strings(&task_ids);
        for row in exec.fetch_all(q).await? {
            let task = required_id(row.get_str("task_id")?)?;
            routing.tasks.insert(
                task,
                TaskRouting {
                    group: required_id(row.get_str("group_id")?)?,
                },
            );
        }
    }

    for chunk in batch_chunks(exec.dialect(), &ids.pages) {
        let page_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT page_id, owner_id, access, chat_id, read_only FROM pages WHERE ")
            .where_space()
            .push("page_id ")
            .in_strings(&page_ids);
        for row in exec.fetch_all(q).await? {
            let page = required_id(row.get_str("page_id")?)?;
            let access = row.get_str("access")?;
            let access = serde_json::from_str::<PageAccess>(&access)
                .map_err(|_| corrupt("page access is not valid JSON"))?;
            let read_only = match row.get_int("read_only")? {
                0 => false,
                1 => true,
                _ => return Err(corrupt("page read_only is not boolean")),
            };
            routing.pages.insert(
                page,
                PageRouting {
                    owner: required_id(row.get_str("owner_id")?)?,
                    access,
                    chat: required_id(row.get_str("chat_id")?)?,
                    read_only,
                },
            );
        }
    }

    for chunk in batch_chunks(exec.dialect(), &ids.vault_requests) {
        let request_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT request_id, chat_id, run_id, acting_id FROM vault_requests WHERE ")
            .where_space()
            .push("request_id ")
            .in_strings(&request_ids);
        for row in exec.fetch_all(q).await? {
            let request = required_id(row.get_str("request_id")?)?;
            routing.vault_requests.insert(
                request,
                VaultRequestRouting {
                    chat: required_id(row.get_str("chat_id")?)?,
                    run: required_id(row.get_str("run_id")?)?,
                    acting: required_id(row.get_str("acting_id")?)?,
                },
            );
        }
    }

    for chunk in batch_chunks(exec.dialect(), &ids.messages) {
        let message_ids = id_strings(chunk);
        let mut q = exec.sql();
        q.push("SELECT message_id, thread_id FROM messages WHERE ")
            .where_space()
            .push("message_id ")
            .in_strings(&message_ids)
            .push(" AND thread_id IS NOT NULL");
        for row in exec.fetch_all(q).await? {
            let message = required_id(row.get_str("message_id")?)?;
            if let Some(thread_id) = parse_id(row.get_opt_str("thread_id")?)? {
                routing.message_threads.insert(message, thread_id);
            }
        }
    }

    Ok(routing)
}

/// Reads the origin facts recorded for one Task.
///
/// `tasks.external_taint` and `tasks.origin_message_id` are authoritative. A
/// Task row whose taint fact is missing (`NULL`) fails closed as tainted: a
/// missing fact cannot prove the Task clean.
pub async fn read_task_created_origin(
    exec: &mut DbExec<'_>,
    task: Id,
) -> Result<Option<neha_record::store::TaskCreatedOrigin>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT external_taint, origin_message_id FROM tasks WHERE ")
        .where_space()
        .push("task_id = ")
        .bind(task);
    let Some(row) = exec.fetch_optional(q).await? else {
        return Ok(None);
    };
    let origin_message = parse_id(row.get_opt_str("origin_message_id")?)?;
    let external_taint = match row.get_opt_int("external_taint")? {
        Some(0) => false,
        Some(1) => true,
        None => {
            // A Task row exists without the fact: fail closed rather than prove
            // it clean.
            true
        }
        Some(_) => return Err(corrupt("a Task external_taint is not boolean")),
    };
    Ok(Some(neha_record::store::TaskCreatedOrigin {
        origin_message,
        external_taint,
    }))
}

/// Returns the UI locale recorded on the most recent Run for `(chat, acting)`
/// that named one, if any.
///
/// The `runs.locale` column is the durable source.
pub async fn read_last_run_locale(
    exec: &mut DbExec<'_>,
    chat: Id,
    acting: Id,
) -> Result<Option<String>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT locale FROM runs WHERE ")
        .where_space()
        .push("chat_id = ")
        .bind(chat)
        .push(" AND acting_id = ")
        .bind(acting)
        .push(" AND locale IS NOT NULL ORDER BY seq DESC LIMIT 1");
    let Some(row) = exec.fetch_optional(q).await? else {
        return Ok(None);
    };
    Ok(row
        .get_opt_str("locale")?
        .filter(|value| !value.trim().is_empty()))
}

/// Reads the Schedule Automation lineage recorded for one Run.
///
/// `runs.origin_automation_id` is authoritative; `NULL` means the Run carries
/// no inherited Schedule.
pub async fn read_run_origin_automation(
    exec: &mut DbExec<'_>,
    run: Id,
    _queued_seq: Seq,
) -> Result<Option<Id>, StoreError> {
    let mut q = exec.sql();
    q.push("SELECT origin_automation_id FROM runs WHERE ")
        .where_space()
        .push("run_id = ")
        .bind(run);
    match exec.fetch_optional(q).await? {
        Some(row) => parse_id(row.get_opt_str("origin_automation_id")?),
        None => Ok(None),
    }
}

/// Reads one event page, filtering out unknown presentation-class rows.
///
/// Reads the physical event page BEFORE checking `meta.floor_seq` so that
/// under PostgreSQL `READ COMMITTED`, if a concurrent retention pass commits
/// `TX 1: meta.floor_seq = candidate` followed by `TX 2: DELETE <= candidate`,
/// any read that could miss a pruned row is guaranteed to observe
/// `floor_seq > cursor` and fail closed with [`StoreError::CursorExpired`].
pub async fn read_events_from(
    exec: &mut DbExec<'_>,
    cursor: Seq,
    limit: usize,
) -> Result<EventPage, StoreError> {
    let page = read_raw_events_from(exec, cursor, limit).await?;
    let floor_seq = crate::store::auxiliary::read_floor_seq(exec).await?;
    if cursor < floor_seq {
        return Err(StoreError::CursorExpired { cursor, floor_seq });
    }
    Ok(EventPage {
        events: page
            .events
            .into_iter()
            .filter_map(|raw| raw.event)
            .collect(),
        next: page.next,
    })
}

/// Reads every physical record row, retaining unknown presentation kinds as
/// `None` so rebuild can validate sequence continuity before skipping them.
pub async fn read_raw_events_from(
    exec: &mut DbExec<'_>,
    cursor: Seq,
    limit: usize,
) -> Result<RawEventPage, StoreError> {
    let limit = i64::try_from(limit.max(1)).unwrap_or(i64::MAX);
    let mut q = exec.sql();
    q.push(EVENTS)
        .push(" WHERE ")
        .where_space()
        .push("seq > ")
        .bind(cursor.as_i64())
        .push(" ORDER BY seq LIMIT ")
        .bind(limit);
    let rows = exec.fetch_all(q).await?;

    let mut events = Vec::with_capacity(rows.len());
    let mut next = cursor;
    for row in &rows {
        let seq = Seq::from_i64(row.get_i64("seq")?).ok_or_else(|| corrupt("negative seq"))?;
        let event = event_from_row(row)?;
        events.push(RawEvent { seq, event });
        next = seq;
    }

    Ok(RawEventPage { events, next })
}
