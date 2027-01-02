//! Vault selection and reasoning/action redaction rules.

use super::*;

/// Context for fail-closed scrubbing of one `present_card` payload across both
/// pre-write event recording (`RunReply`/`ActionStarted`) and card staging.
pub(super) struct ViewCardScrubContext<'a> {
    pub(super) state: neha_record::state::StateRef<'a>,
    pub(super) store: &'a dyn neha_record_sql::store::RecordBackend,
    pub(super) secrets: Option<&'a Secrets>,
    pub(super) plane: Option<&'a crate::commands::plane::CommandPlane>,
    pub(super) run_secret: Option<&'a str>,
    pub(super) computer: Id,
    pub(super) extra_computers: Vec<Id>,
    pub(super) extra_prefixes: Vec<String>,
    pub(super) bot: Id,
    pub(super) acting: Id,
    pub(super) run: Id,
}

/// Builds the fail-closed secret set and hidden Local Workspace path prefixes
/// shared by `present_card` and `present_widget` scrubbing.
async fn build_card_scrubber(
    ctx: ViewCardScrubContext<'_>,
) -> Result<(neha::redact::SecretSet, Vec<String>), String> {
    let selection = match ctx.secrets {
        Some(secrets) => {
            match secret_scrubber_selection(
                ctx.store,
                ctx.state,
                secrets,
                ctx.acting,
                ctx.bot,
                Some(ctx.run),
            )
            .await
            {
                Ok(selection) => selection,
                Err(error) => {
                    tracing::warn!(
                        target: "neha::vault",
                        event = "vault.fail",
                        error = %neha::diagnostics::scrub_error(&error),
                        "a Vault selection failure stops a view Card"
                    );
                    return Err("the Space could not verify this Card against its Vault".to_owned());
                }
            }
        }
        None => VaultSelection::default(),
    };
    if let Some(unreadable) = selection.unreadable.first() {
        tracing::warn!(
            target: "neha::vault",
            event = "vault.fail",
            entry = %unreadable.entry,
            name = %unreadable.name,
            "an unreadable Vault entry stops a view Card"
        );
        return Err("the Space could not verify this Card against its Vault".to_owned());
    }

    let (computers, hidden_local_computers, mut prefixes, mcp_servers, secret_names) = {
        let Ok(state) = ctx.state.read() else {
            return Err("the Space state is locked".to_owned());
        };
        let run_view = state.runs.get(&ctx.run);
        let chat = run_view.map(|run| run.chat);
        let shared_container = chat.is_some_and(|chat| state.is_threaded_container(chat));

        let mut computers = vec![ctx.computer];
        for computer in state.granted_computers(ctx.bot) {
            if !computers.contains(&computer) {
                computers.push(computer);
            }
        }
        // Include Computers recorded on this Run's actions so a mid-run Grant
        // revocation or Run resume still scrubs historical exposures and
        // hidden Local Workspace paths.
        if let Some(run_view) = run_view {
            for action in &run_view.actions {
                if let Some(computer) = action.computer
                    && !computers.contains(&computer)
                {
                    computers.push(computer);
                }
            }
        }
        for computer in ctx.extra_computers {
            if !computers.contains(&computer) {
                computers.push(computer);
            }
        }

        let mut hidden_local_computers = Vec::new();
        let mut prefixes = ctx.extra_prefixes;
        for &target in &computers {
            if let Some(computer) = state.computers.get(&target)
                && computer.kind == "local"
                && (computer.owner != ctx.acting || shared_container)
            {
                hidden_local_computers.push(target);
                if !computer.working_dir.trim().is_empty() {
                    prefixes.push(computer.working_dir.clone());
                }
            }
        }

        let mcp_servers: Vec<Id> = state
            .mcps
            .iter()
            .filter(|view| match view.scope {
                neha::record::McpScope::Space => true,
                neha::record::McpScope::User => view.user == Some(ctx.acting),
            })
            .map(|view| view.server)
            .collect();
        let mut secret_names = Vec::with_capacity(mcp_servers.len() * 6 + state.providers.len());
        for server in &mcp_servers {
            for slot in [Some(ctx.acting), None] {
                secret_names.push(crate::secrets::mcp_name(*server, slot));
                secret_names.push(crate::secrets::mcp_oauth_token_name(*server, slot));
            }
            for slot in [None, Some(ctx.acting)] {
                secret_names.push(crate::secrets::mcp_oauth_client_name(*server, slot));
            }
        }
        for provider in state.providers.values() {
            if provider.scope == neha::usage::ProviderScope::Space
                || (provider.scope == neha::usage::ProviderScope::Personal
                    && provider.owner == Some(ctx.acting))
            {
                secret_names.push(crate::secrets::provider_name(provider.id));
            }
        }
        secret_names.sort_unstable();
        secret_names.dedup();
        (
            computers,
            hidden_local_computers,
            prefixes,
            mcp_servers,
            secret_names,
        )
    };
    if let Some(plane) = ctx.plane {
        for target in hidden_local_computers {
            if let Some(pinned) = plane
                .runtime
                .lock()
                .ok()
                .and_then(|runtime| runtime.run_workspace(ctx.run, target))
                && !pinned.trim().is_empty()
            {
                prefixes.push(pinned);
            }
            if let Some(reported) = plane
                .links
                .link(target)
                .and_then(|link| link.reported_workspace())
                && !reported.trim().is_empty()
            {
                prefixes.push(reported);
            }
        }
    }

    let mut builder = neha::redact::SecretSet::builder();
    if let Some(token) = ctx.run_secret {
        builder.add_secret(token);
    }
    for computer in computers {
        let Some(computer_values) = redaction_values(
            ctx.state,
            ctx.store,
            bot_secrets(ctx.secrets),
            ctx.acting,
            computer,
            &selection,
        )
        .await
        else {
            return Err("the Space could not verify this Card against its Vault".to_owned());
        };
        for value in computer_values {
            builder.add_secret(value.as_str());
        }
    }

    if let Some(secrets) = ctx.secrets
        && !secret_names.is_empty()
    {
        let opened = secrets
            .open_secrets_batch(&secret_names)
            .await
            .map_err(|_| "the Space could not verify this Card against its Vault".to_owned())?;
        for server in &mcp_servers {
            for slot in [Some(ctx.acting), None] {
                for (key, oauth_row) in [
                    (crate::secrets::mcp_name(*server, slot), false),
                    (crate::secrets::mcp_oauth_token_name(*server, slot), true),
                ] {
                    match opened.get(&key) {
                        Some(Ok(value)) => match crate::secrets::StoredMcpCredential::decode(value)
                        {
                            Ok(crate::secrets::StoredMcpCredential::OAuth(credential)) => {
                                for secret in credential.secret_values() {
                                    builder.add_secret(&secret);
                                }
                            }
                            Ok(crate::secrets::StoredMcpCredential::Static(token))
                                if !oauth_row =>
                            {
                                builder.add_secret(&token);
                            }
                            Ok(_) | Err(_) => {
                                return Err(
                                    "the Space could not verify this Card against its Vault"
                                        .to_owned(),
                                );
                            }
                        },
                        Some(Err(_)) => {
                            return Err(
                                "the Space could not verify this Card against its Vault".to_owned()
                            );
                        }
                        None => {}
                    }
                }
            }
            for slot in [None, Some(ctx.acting)] {
                match opened.get(&crate::secrets::mcp_oauth_client_name(*server, slot)) {
                    Some(Ok(value)) => match crate::secrets::OAuthClientSecret::decode(value) {
                        Ok(client) => {
                            builder.add_secret(&client.secret);
                        }
                        Err(_) => {
                            return Err(
                                "the Space could not verify this Card against its Vault".to_owned()
                            );
                        }
                    },
                    Some(Err(_)) => {
                        return Err(
                            "the Space could not verify this Card against its Vault".to_owned()
                        );
                    }
                    None => {}
                }
            }
        }
        for (name, result) in &opened {
            if name.starts_with("provider:") {
                match result {
                    Ok(value) if value.len() >= neha::vault::MIN_SCRUB_BYTES => {
                        builder.add_secret(value);
                    }
                    Ok(_) => {}
                    Err(_) => {
                        return Err(
                            "the Space could not verify this Card against its Vault".to_owned()
                        );
                    }
                }
            }
        }
    }

    let secrets = builder.build();
    // Normalize trailing separators and sort longest-first so nested workspaces
    // (e.g. "/Users/ada/client-x" and "/Users/ada") never leave a leaked subpath.
    let mut normalized_prefixes: Vec<String> = prefixes
        .into_iter()
        .map(|prefix| prefix.trim_end_matches(['/', '\\']).to_owned())
        .filter(|prefix| !prefix.is_empty())
        .collect();
    normalized_prefixes.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    normalized_prefixes.dedup();
    Ok((secrets, normalized_prefixes))
}

/// Scrubs and validates one `ViewCardInput` against Vault entries, historical
/// exposures across home and granted Computers, enabled Bot MCP credentials,
/// Provider API keys, and hidden Local Workspace paths.
///
/// Fails closed if any Vault entry or enabled MCP credential cannot be read,
/// or if any user-authored string or long numeric Meter reading carries a
/// base64-encoded or residual secret.
pub(super) async fn scrub_view_card_for_run(
    ctx: ViewCardScrubContext<'_>,
    arguments: neha::record::ViewCardInput,
) -> Result<neha::record::ViewCardInput, String> {
    let (secrets, normalized_prefixes) = build_card_scrubber(ctx).await?;

    let mut input = arguments.normalized();
    // Every external URL a Card carries must survive scrubbing unchanged.
    // `url::Url::parse` accepts `[redacted]` in a query or path (and the
    // validator only sees the scrubbed value), so a rewritten URL could still
    // look valid while carrying a marker in place of a Vault value. A URL that
    // changes at all is refused instead of being silently rewritten.
    let urls_before = input.external_urls();
    if input.any_text(|text| secrets.contains_in_base64(text)) {
        return Err("a view Card cannot carry a credential".to_owned());
    }
    input.scrub_text(|text| {
        let scrubbed = secrets.scrub_text(text);
        if normalized_prefixes.is_empty() {
            scrubbed
        } else {
            hide_workspace_paths(&scrubbed, &normalized_prefixes)
        }
    });
    let input = input.normalized();
    if input.external_urls() != urls_before {
        return Err("a view Card URL cannot carry a credential".to_owned());
    }
    input.validate().map_err(|error| error.to_string())?;
    if input.any_text(|text| secrets.contains_unredacted_in_text(text))
        || input.any_meter_number(|number| {
            let formatted = number.to_string();
            let int_formatted =
                (number.is_finite() && number.fract() == 0.0).then(|| format!("{number:.0}"));
            (formatted.len() >= neha::vault::MIN_SCRUB_BYTES
                && secrets.contains_unredacted_in_text(&formatted))
                || int_formatted.as_deref().is_some_and(|digits| {
                    digits.len() >= neha::vault::MIN_SCRUB_BYTES
                        && secrets.contains_unredacted_in_text(digits)
                })
        })
    {
        return Err("a view Card cannot carry a credential".to_owned());
    }
    Ok(input)
}

/// Scrubs and validates one `present_widget` payload (metadata + HTML) against
/// Vault entries, historical exposures, MCP credentials, Provider API keys,
/// and hidden Local Workspace paths.
///
/// Fails closed if any Vault entry cannot be read or if base64-encoded or
/// residual secrets remain in `title`, `description`, or `html`.
pub(super) async fn scrub_widget_for_run(
    ctx: ViewCardScrubContext<'_>,
    mut call: neha_loop::tools::PresentWidgetCall,
) -> Result<neha_loop::tools::PresentWidgetCall, String> {
    let (secrets, normalized_prefixes) = build_card_scrubber(ctx).await?;
    let has_base64 = contains_embedded_base64_secret(&secrets, &call.input.title)
        || call
            .input
            .description
            .as_deref()
            .is_some_and(|description| contains_embedded_base64_secret(&secrets, description))
        || contains_embedded_base64_secret(&secrets, &call.html);
    if has_base64 {
        return Err("a widget Card cannot carry a credential".to_owned());
    }
    let scrub_one = |text: &str| {
        let scrubbed = secrets.scrub_text(text);
        if normalized_prefixes.is_empty() {
            scrubbed
        } else {
            hide_workspace_paths(&scrubbed, &normalized_prefixes)
        }
    };
    call.input.title = scrub_one(&call.input.title);
    call.input.description = call.input.description.as_deref().map(scrub_one);
    call.html = scrub_one(&call.html);
    call.input = call.input.normalize().map_err(|error| error.to_string())?;
    neha::record::validate_widget_html(&call.html).map_err(|error| error.to_string())?;
    let has_residual = secrets.contains_unredacted_in_text(&call.input.title)
        || call
            .input
            .description
            .as_deref()
            .is_some_and(|description| secrets.contains_unredacted_in_text(description))
        || secrets.contains_unredacted_in_text(&call.html);
    if has_residual {
        return Err("a widget Card cannot carry a credential".to_owned());
    }
    Ok(call)
}

fn task_status_scrub_string(
    text: &str,
    secrets: &neha::redact::SecretSet,
    prefixes: &[String],
) -> Result<String, String> {
    if contains_embedded_base64_secret(secrets, text) {
        return Err("a Task Status Card cannot carry a credential".to_owned());
    }
    let scrubbed = secrets.scrub_text(text);
    let scrubbed = if prefixes.is_empty() {
        scrubbed
    } else {
        hide_workspace_paths(&scrubbed, prefixes)
    };
    if secrets.contains_unredacted_in_text(&scrubbed) {
        return Err("a Task Status Card cannot carry a credential".to_owned());
    }
    Ok(scrubbed)
}

fn task_status_scrub_url(
    url: &str,
    secrets: &neha::redact::SecretSet,
    prefixes: &[String],
) -> Result<(), String> {
    if contains_embedded_base64_secret(secrets, url) || secrets.contains_unredacted_in_text(url) {
        return Err("a Task Status Card URL cannot carry a credential".to_owned());
    }
    let scrubbed = secrets.scrub_text(url);
    let scrubbed = if prefixes.is_empty() {
        scrubbed
    } else {
        hide_workspace_paths(&scrubbed, prefixes)
    };
    if scrubbed != url {
        return Err("a Task Status Card URL cannot carry a credential".to_owned());
    }
    Ok(())
}

/// Scrubs and validates one `present_task_status` call against Vault entries,
/// historical exposures, MCP credentials, Provider keys, and hidden Local
/// Workspace paths. Fails closed like `present_card` scrubbing.
pub(super) async fn scrub_present_task_status_call_for_run(
    ctx: ViewCardScrubContext<'_>,
    mut call: neha_loop::tools::PresentTaskStatusCall,
) -> Result<neha_loop::tools::PresentTaskStatusCall, String> {
    let (secrets, normalized_prefixes) = build_card_scrubber(ctx).await?;
    let scrub_text = |text: &str| -> Result<String, String> {
        task_status_scrub_string(text, &secrets, &normalized_prefixes)
    };
    let scrub_link = |link: &mut Option<neha::record::TaskDetailLink>| -> Result<(), String> {
        let Some(link) = link else {
            return Ok(());
        };
        task_status_scrub_url(&link.url, &secrets, &normalized_prefixes)?;
        let label = scrub_text(&link.label)?;
        neha::record::check_strict_text(
            &label,
            neha::record::MAX_TASK_DETAIL_LINK_LABEL_CHARS,
            "a task_detail link label",
        )
        .map_err(|error| error.to_string())?;
        link.label = label;
        link.validate().map_err(|error| error.to_string())
    };
    match &mut call {
        neha_loop::tools::PresentTaskStatusCall::Ref { .. } => {}
        neha_loop::tools::PresentTaskStatusCall::List { title, items, .. } => {
            let scrubbed = scrub_text(title)?;
            neha::record::check_strict_text(
                &scrubbed,
                neha::record::MAX_TASK_LIST_TITLE_CHARS,
                "a task_list title",
            )
            .map_err(|error| error.to_string())?;
            *title = scrubbed;
            for item in items {
                if let Some(note) = &item.note {
                    let scrubbed = scrub_text(note)?;
                    neha::record::check_strict_text(
                        &scrubbed,
                        neha::record::MAX_TASK_STATUS_NOTE_CHARS,
                        "a task_list note",
                    )
                    .map_err(|error| error.to_string())?;
                    item.note = Some(scrubbed);
                }
            }
        }
        neha_loop::tools::PresentTaskStatusCall::Detail {
            task: _,
            completed,
            next_steps,
            failure_reason,
            failure_link,
        } => {
            for item in completed {
                let scrubbed = scrub_text(&item.text)?;
                neha::record::check_strict_text(
                    &scrubbed,
                    neha::record::MAX_TASK_DETAIL_ITEM_CHARS,
                    "a task_detail completed item",
                )
                .map_err(|error| error.to_string())?;
                item.text = scrubbed;
                scrub_link(&mut item.link)?;
            }
            for step in next_steps {
                let scrubbed = scrub_text(&step.text)?;
                neha::record::check_strict_text(
                    &scrubbed,
                    neha::record::MAX_TASK_DETAIL_ITEM_CHARS,
                    "a task_detail next step",
                )
                .map_err(|error| error.to_string())?;
                step.text = scrubbed;
                scrub_link(&mut step.link)?;
            }
            if let Some(reason) = failure_reason {
                let scrubbed = scrub_text(reason)?;
                neha::record::check_strict_text(
                    &scrubbed,
                    neha::record::MAX_TASK_DETAIL_FAILURE_REASON_CHARS,
                    "a task_detail failure reason",
                )
                .map_err(|error| error.to_string())?;
                *reason = scrubbed;
            }
            scrub_link(failure_link)?;
        }
    }
    Ok(call)
}

fn scrub_task_status_json(
    value: &mut Value,
    secrets: &neha::redact::SecretSet,
    prefixes: &[String],
) -> Result<(), String> {
    match value {
        Value::Object(map) => {
            for (key, entry) in map.iter_mut() {
                if key == "url" {
                    if let Some(url) = entry.as_str() {
                        task_status_scrub_url(url, secrets, prefixes)?;
                    }
                } else if matches!(
                    key.as_str(),
                    "task" | "group" | "thread" | "kind" | "state" | "note_state" | "owner"
                ) {
                    continue;
                } else {
                    scrub_task_status_json(entry, secrets, prefixes)?;
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                scrub_task_status_json(item, secrets, prefixes)?;
            }
        }
        Value::String(text) => {
            *text = task_status_scrub_string(text, secrets, prefixes)?;
        }
        _ => {}
    }
    Ok(())
}

/// Scrubs one built Task Status Card input and re-validates its strict schema.
pub(super) async fn scrub_task_status_card_for_run(
    ctx: ViewCardScrubContext<'_>,
    kind: &str,
    mut input: Value,
) -> Result<Value, String> {
    let (secrets, normalized_prefixes) = build_card_scrubber(ctx).await?;
    scrub_task_status_json(&mut input, &secrets, &normalized_prefixes)?;
    match kind {
        neha::record::TASK_CARD_KIND => {
            let parsed = neha::record::TaskCardReference::from_json_value(&input)
                .map_err(|error| error.to_string())?;
            serde_json::to_value(parsed).map_err(|error| error.to_string())
        }
        neha::record::TASK_LIST_CARD_KIND => {
            let parsed = neha::record::TaskListCardInput::from_json_value(&input)
                .map_err(|error| error.to_string())?;
            serde_json::to_value(parsed).map_err(|error| error.to_string())
        }
        neha::record::TASK_DETAIL_CARD_KIND => {
            let parsed = neha::record::TaskDetailCardInput::from_json_value(&input)
                .map_err(|error| error.to_string())?;
            serde_json::to_value(parsed).map_err(|error| error.to_string())
        }
        _ => Err("unknown Task Status Card kind".to_owned()),
    }
}

/// Fail-closed verification and path-hiding for one `schedule_wake` reason.
///
/// Reuses [`build_card_scrubber`] so Vault entries, historical Computer
/// exposures, MCP credentials, Provider API keys, the Run token, and hidden
/// Local Workspace paths are all enforced by the same authoritative scrubber.
pub(super) async fn verify_deferred_wake_reason_for_run(
    ctx: ViewCardScrubContext<'_>,
    reason: &str,
) -> Result<String, String> {
    let (secrets, normalized_prefixes) = build_card_scrubber(ctx).await.map_err(|error| {
        if error.contains("state is locked") {
            error
        } else {
            "the Space could not verify this schedule_wake reason against its Vault".to_owned()
        }
    })?;
    let carries_secret = |text: &str| {
        contains_embedded_base64_secret(&secrets, text)
            || secrets.scrub_text(text) != text
            || secrets.contains_unredacted_in_text(text)
    };
    // Check the raw reason first so a multi-line Vault value cannot hide behind
    // the whitespace normalization that `sanitize_reason` applies below.
    if carries_secret(reason) {
        return Err("schedule_wake reason must not contain a secret or credential".to_owned());
    }
    let normalized = crate::commands::deferred_wake::sanitize_reason(reason).ok_or_else(|| {
        format!(
            "schedule_wake reason must be non-empty and at most {} characters",
            neha_loop::tools::MAX_WAKE_REASON_CHARS
        )
    })?;
    // Re-check after normalization so control characters cannot split a
    // space-bearing secret or path that is later rejoined on storage.
    if carries_secret(&normalized) {
        return Err("schedule_wake reason must not contain a secret or credential".to_owned());
    }
    let cleaned = if normalized_prefixes.is_empty() {
        normalized
    } else {
        hide_workspace_paths(&normalized, &normalized_prefixes)
    };
    if contains_embedded_base64_secret(&secrets, &cleaned)
        || secrets.contains_unredacted_in_text(&cleaned)
    {
        return Err("schedule_wake reason must not contain a secret or credential".to_owned());
    }
    Ok(cleaned)
}

/// Checks whether `text` itself or any embedded base64/base64url token inside
/// `text` (for example `<div>...</div>`, `data-k=<b64>`, `//<b64>`, `atob("...")`,
/// line-wrapped base64, or a `data:` URI) decodes to a secret in `secrets`.
fn contains_embedded_base64_secret(secrets: &neha::redact::SecretSet, text: &str) -> bool {
    // 6-byte minimum secret (`MIN_SCRUB_BYTES`) encodes to 8 base64 chars.
    const MIN_B64_CHARS: usize = 8;

    if secrets.contains_in_base64(text) {
        return true;
    }

    let check_candidate = |raw: &str| -> bool {
        if raw.len() < MIN_B64_CHARS {
            return false;
        }
        if secrets.contains_in_base64(raw) {
            return true;
        }
        // JS single-line comments (`//<b64>`) or path prefixes (`/<b64>`) place
        // leading `/` bytes adjacent to base64 payloads; strip leading `/` and retry.
        let trimmed = raw.trim_start_matches('/');
        trimmed.len() >= MIN_B64_CHARS
            && trimmed.len() != raw.len()
            && secrets.contains_in_base64(trimmed)
    };

    // Pass 1: contiguous base64 runs where `=` is only accepted as 1-2 trailing
    // padding characters (an interior `=` such as `data-k=<b64>` or `let x=<b64>`
    // splits cleanly so the RHS base64 payload starts at byte 0).
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && !is_base64_body_byte(bytes[i]) {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && is_base64_body_byte(bytes[i]) {
            i += 1;
        }
        let mut end = i;
        // Consume up to 2 trailing `=` padding characters.
        let mut pad = 0;
        while end < bytes.len() && bytes[end] == b'=' && pad < 2 {
            end += 1;
            pad += 1;
        }
        if let Some(slice) = text.get(start..end)
            && check_candidate(slice)
        {
            return true;
        }
        i = end;
    }

    // Pass 2: ASCII-whitespace-collapsed runs (matching browser `atob()`'s
    // whitespace stripping) to catch line-wrapped base64 payloads such as
    // `atob("c2std2lkZ2V0\nLXNlY3JldC04ODg4OA==")`.
    let mut j = 0;
    let mut buf = String::new();
    while j < bytes.len() {
        while j < bytes.len() && !is_base64_body_byte(bytes[j]) {
            j += 1;
        }
        buf.clear();
        let mut saw_whitespace = false;
        let mut pad = 0usize;
        while j < bytes.len() {
            let b = bytes[j];
            if is_base64_body_byte(b) && pad == 0 {
                buf.push(b as char);
                j += 1;
            } else if b == b'=' && pad < 2 {
                buf.push('=');
                pad += 1;
                j += 1;
            } else if b.is_ascii_whitespace() {
                saw_whitespace = true;
                j += 1;
            } else {
                break;
            }
        }
        if saw_whitespace && check_candidate(&buf) {
            return true;
        }
    }

    false
}

fn is_base64_body_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'/' | b'-' | b'_')
}

/// Replaces each Workspace directory in a tool result with the redaction
/// marker, so a non-owner or shared-container Run on a Local Computer never
/// reads its path.
pub(super) fn hide_workspace_paths(text: &str, prefixes: &[String]) -> String {
    let mut hidden = text.to_owned();
    for prefix in prefixes {
        let prefix = prefix.trim_end_matches(['/', '\\']);
        if !prefix.is_empty() && hidden.contains(prefix) {
            hidden = hidden.replace(prefix, neha::redact::REDACTED);
        }
    }
    hidden
}

/// Resolves the Vault selection shared by action and reasoning redaction.
async fn selected_vault_values(
    state: neha_record::state::StateRef<'_>,
    store: &dyn neha_record_sql::store::RecordBackend,
    secrets: Option<&Secrets>,
    system_env: &[(String, String)],
    acting: Id,
    bot: Id,
    run: Id,
) -> Result<VaultSelection, String> {
    let Some(secrets) = secrets else {
        return Ok(VaultSelection {
            environment: secret_pairs_from_plain(system_env),
            ..VaultSelection::default()
        });
    };
    let mut selection =
        crate::vault::secret_action_selection(store, state, secrets, acting, bot, Some(run))
            .await?;
    let mut env = secret_pairs_from_plain(system_env);
    env.extend(selection.environment);
    selection.environment = env;

    Ok(selection)
}

/// The Vault-aware reasoning scrubber used by one Run execution.
pub(crate) struct VaultReasoningRedactor<'a> {
    secret: Option<String>,
    system_env: Vec<(String, String)>,
    state: neha_record::state::StateRef<'a>,
    store: &'a dyn neha_record_sql::store::RecordBackend,
    secrets: Option<&'a Secrets>,
    plane: Option<&'a crate::commands::plane::CommandPlane>,
    computer: Id,
    bot: Id,
    acting: Id,
    run: Id,
    /// The last compiled reasoning scrubber and the Vault redaction epoch it
    /// was built at.
    scrubber: Mutex<Option<CachedVaultScrubber>>,
    /// How many times the cached set was rebuilt, for tests that prove an
    /// unchanged Vault epoch reuses it.
    #[cfg(test)]
    rebuilds: std::sync::atomic::AtomicUsize,
}

/// The compiled Vault reasoning scrubber one redaction epoch produced.
struct CachedVaultScrubber {
    /// The Vault redaction epoch this set was built at.
    epoch: u64,
    /// The compiled set. It keeps only the compiled Aho-Corasick automatons,
    /// with no extra plaintext value list and no streaming pattern-tail
    /// copies: the values it was built from are dropped and cleared before it
    /// is stored. The automatons still carry secret-derived material; they
    /// live as long as this Run's redactor holds this epoch and are released
    /// when the epoch changes or the Run ends.
    secrets: Arc<neha::redact::SecretSet>,
}

impl<'a> VaultReasoningRedactor<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        secret: Option<String>,
        system_env: Vec<(String, String)>,
        state: neha_record::state::StateRef<'a>,
        store: &'a dyn neha_record_sql::store::RecordBackend,
        secrets: Option<&'a Secrets>,
        computer: Id,
        bot: Id,
        acting: Id,
        run: Id,
    ) -> Self {
        Self {
            secret,
            system_env,
            state,
            store,
            secrets,
            plane: None,
            computer,
            bot,
            acting,
            run,
            scrubber: Mutex::new(None),
            #[cfg(test)]
            rebuilds: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Attaches the Space's [`CommandPlane`] so pre-write `present_card`
    /// scrubbing also resolves pinned and daemon-reported Local Workspaces.
    pub(crate) fn with_plane(mut self, plane: &'a crate::commands::plane::CommandPlane) -> Self {
        self.plane = Some(plane);
        self
    }

    /// Returns the compiled reasoning scrubber for the current Vault epoch.
    ///
    /// The set covers this Run's token and every Vault value the acting User's
    /// Computer may hold. It is cached by the state's `vault_redaction_epoch`:
    /// a Vault save, update, request, grant, use, removal, or Run end moves
    /// that epoch, so the next scrub re-reads the record and the sealed store
    /// instead of trusting a stale set. `None` means the Space cannot name
    /// every value, and the caller must withhold its output.
    async fn reasoning_secrets(&self) -> Option<Arc<neha::redact::SecretSet>> {
        let epoch = self.state.read().ok()?.vault_redaction_epoch();
        {
            let cached = self
                .scrubber
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if let Some(cached) = cached.as_ref()
                && cached.epoch == epoch
            {
                return Some(Arc::clone(&cached.secrets));
            }
        }
        let selection = selected_vault_values(
            self.state,
            self.store,
            self.secrets,
            &self.system_env,
            self.acting,
            self.bot,
            self.run,
        )
        .await
        .ok()?;
        let values = redaction_values(
            self.state,
            self.store,
            bot_secrets(self.secrets),
            self.acting,
            self.computer,
            &selection,
        )
        .await?;
        // The cached set keeps only the compiled automatons, never the extra
        // plaintext value list or streaming tail copies: `build` clears the
        // values it was built from. The automatons still carry secret-derived
        // material and live as long as this Run's redactor holds this epoch,
        // being released when the epoch changes or the Run ends.
        let secrets = Arc::new(neha::redact::run(self.secret.as_deref(), &values));
        #[cfg(test)]
        self.rebuilds
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut cached = self
            .scrubber
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        // A concurrent rebuild for an older epoch never replaces a newer one.
        if cached.as_ref().is_none_or(|cached| cached.epoch <= epoch) {
            *cached = Some(CachedVaultScrubber {
                epoch,
                secrets: Arc::clone(&secrets),
            });
        }
        Some(secrets)
    }

    /// Returns how many times the cached scrubber was rebuilt, for tests.
    #[cfg(test)]
    fn cache_rebuilds(&self) -> usize {
        self.rebuilds.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns the cached scrubber, for tests that check what it holds.
    #[cfg(test)]
    fn cached_secrets(&self) -> Option<Arc<neha::redact::SecretSet>> {
        self.scrubber
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_ref()
            .map(|cached| Arc::clone(&cached.secrets))
    }
}

impl ReasoningRedactor for VaultReasoningRedactor<'_> {
    fn row(
        &self,
        capture: ReasoningCapture,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<neha_record_sql::store::ReasoningRow, LoopError>,
                > + Send
                + '_,
        >,
    > {
        Box::pin(async move {
            if capture.text.is_none() {
                return Ok(reasoning_row(capture));
            }
            let Some(secrets) = self.reasoning_secrets().await else {
                // The reply still commits; only its reasoning is hidden when
                // the Space cannot name every value it must erase.
                return Ok(reasoning_row(ReasoningCapture {
                    text: None,
                    redacted: capture.redacted,
                }));
            };
            let scrubbed = Scrubbed::from_shared(secrets);
            Ok(reasoning_row_with(capture, &scrubbed))
        })
    }

    fn review_texts<'a>(
        &'a self,
        texts: Vec<String>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<Vec<String>>> + Send + 'a>> {
        Box::pin(async move {
            // Reviewing is never worth a partial scrub: when the Space cannot
            // name every value the Computer holds, the caller asks the User.
            let scrubbed = Scrubbed::from_shared(self.reasoning_secrets().await?);

            Some(texts.into_iter().map(|text| scrubbed.text(&text)).collect())
        })
    }

    fn scrub_summary<'a>(
        &'a self,
        text: &'a str,
        limit: usize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Option<String>> + Send + 'a>> {
        Box::pin(async move {
            // Free-text display summaries fail closed: a Space that cannot
            // name every value this Run must erase drops the summary so the
            // caller falls back to its deterministic rule summary.
            let scrubbed = Scrubbed::from_shared(self.reasoning_secrets().await?);
            sanitize_summary(text, &scrubbed, limit)
        })
    }

    fn scrub_present_card<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + 'a>> {
        Box::pin(async move {
            let Ok(parsed) = neha::record::ViewCardInput::parse_and_normalize_tool(arguments)
            else {
                return json!({"redacted": true});
            };
            let ctx = ViewCardScrubContext {
                state: self.state,
                store: self.store,
                secrets: self.secrets,
                plane: self.plane,
                run_secret: self.secret.as_deref(),
                computer: self.computer,
                extra_computers: Vec::new(),
                extra_prefixes: Vec::new(),
                bot: self.bot,
                acting: self.acting,
                run: self.run,
            };
            match scrub_view_card_for_run(ctx, parsed).await {
                Ok(scrubbed) => {
                    serde_json::to_value(&scrubbed).unwrap_or_else(|_| json!({"redacted": true}))
                }
                Err(_) => json!({"redacted": true}),
            }
        })
    }

    fn scrub_present_widget<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + 'a>> {
        Box::pin(async move {
            let Ok(parsed) = neha_loop::tools::parse_present_widget_value(arguments) else {
                return json!({"redacted": true});
            };
            let ctx = ViewCardScrubContext {
                state: self.state,
                store: self.store,
                secrets: self.secrets,
                plane: self.plane,
                run_secret: self.secret.as_deref(),
                computer: self.computer,
                extra_computers: Vec::new(),
                extra_prefixes: Vec::new(),
                bot: self.bot,
                acting: self.acting,
                run: self.run,
            };
            match scrub_widget_for_run(ctx, parsed).await {
                Ok(scrubbed) => {
                    let mut obj = serde_json::to_value(&scrubbed.input)
                        .ok()
                        .and_then(|value| value.as_object().cloned())
                        .unwrap_or_default();
                    obj.insert("html_bytes".to_owned(), json!(scrubbed.html.len()));
                    Value::Object(obj)
                }
                Err(_) => json!({"redacted": true}),
            }
        })
    }

    fn scrub_schedule_wake<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + 'a>> {
        Box::pin(async move {
            let Ok(neha_loop::tools::Call::Space(neha_loop::SpaceCall::ScheduleWake(call))) =
                neha_loop::tools::parse(neha_loop::tools::SCHEDULE_WAKE, &arguments.to_string())
            else {
                return json!({"redacted": true});
            };
            match call {
                neha_loop::tools::ScheduleWakeCall::Cancel => json!({"cancel": true}),
                neha_loop::tools::ScheduleWakeCall::Schedule {
                    delay_seconds,
                    reason,
                } => {
                    let ctx = ViewCardScrubContext {
                        state: self.state,
                        store: self.store,
                        secrets: self.secrets,
                        plane: self.plane,
                        run_secret: self.secret.as_deref(),
                        computer: self.computer,
                        extra_computers: Vec::new(),
                        extra_prefixes: Vec::new(),
                        bot: self.bot,
                        acting: self.acting,
                        run: self.run,
                    };
                    match verify_deferred_wake_reason_for_run(ctx, &reason).await {
                        Ok(cleaned) => json!({
                            "delay_seconds": delay_seconds,
                            "reason": cleaned,
                        }),
                        Err(_) => json!({"redacted": true}),
                    }
                }
            }
        })
    }

    fn scrub_present_task_status<'a>(
        &'a self,
        arguments: &'a Value,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Value> + Send + 'a>> {
        Box::pin(async move {
            let Ok(parsed) = neha_loop::tools::parse_present_task_status_value(arguments) else {
                return json!({"redacted": true});
            };
            let ctx = ViewCardScrubContext {
                state: self.state,
                store: self.store,
                secrets: self.secrets,
                plane: self.plane,
                run_secret: self.secret.as_deref(),
                computer: self.computer,
                extra_computers: Vec::new(),
                extra_prefixes: Vec::new(),
                bot: self.bot,
                acting: self.acting,
                run: self.run,
            };
            match scrub_present_task_status_call_for_run(ctx, parsed).await {
                Ok(scrubbed) => neha_loop::tools::present_task_status_to_value(&scrubbed),
                Err(_) => json!({"redacted": true}),
            }
        })
    }
}

impl RedactingRuntime<'_> {
    /// Resolves the Vault entries one action receives now.
    ///
    /// It reads the record and the sealed store each time, on purpose: the
    /// Vault is the User's, and the User may remove an entry while the Bot
    /// works. A value the Space cannot read is left out of the environment:
    /// the action still runs with the other entries. A strict caller (an MCP
    /// call, a recovered output) checks `unreadable` and refuses value-free
    /// instead of acting on a partial selection.
    pub(crate) async fn vault_selection(&self) -> Result<VaultSelection, String> {
        selected_vault_values(
            self.state,
            self.store,
            self.secrets,
            &self.system_env,
            self.acting,
            self.bot,
            self.run,
        )
        .await
    }

    /// Resolves only the Vault values a non-delivering action's scrubber
    /// needs; shell and process delivery stays on [`Self::vault_selection`].
    pub(super) async fn vault_scrubber_selection(&self) -> Result<VaultSelection, String> {
        let Some(secrets) = self.secrets else {
            return Ok(VaultSelection::default());
        };
        secret_scrubber_selection(
            self.store,
            self.state,
            secrets,
            self.acting,
            self.bot,
            Some(self.run),
        )
        .await
    }

    /// Finalizes one Computer action's result: scrubs it or withholds it.
    ///
    /// The scrubber gets this action's delivered values plus every value the
    /// acting Computer was exposed to before. A historical value is
    /// redaction-only: opening it here never places it in the environment, the
    /// audit, the log, or the record; it only lets the result lose a copy the
    /// Computer's shared workspace may still hold, which a Bot that never
    /// selected the entry could otherwise echo.
    ///
    /// A historical entry that cannot be read now already has a value on the
    /// Computer that the Space cannot name, so the result is withheld whole
    /// with the neutral note instead of being scrubbed. The same withholding
    /// applies when the action's own selection named an entry this Computer was
    /// delivered before and that entry cannot be read now: its earlier value is
    /// unknown.
    #[cfg(test)]
    pub(crate) async fn finalize_result(
        &self,
        result: neha_computer::ActionResult,
        selection: &VaultSelection,
    ) -> neha_computer::ActionResult {
        self.finalize_result_for(self.computer, result, selection)
            .await
    }

    /// Finalizes one Computer action's result for `target`.
    ///
    /// A User acting for a Local Computer's owner sees the machine's
    /// directories; another User acting through a shared Bot does not.
    pub(crate) async fn finalize_result_for(
        &self,
        target: Id,
        result: neha_computer::ActionResult,
        selection: &VaultSelection,
    ) -> neha_computer::ActionResult {
        self.finalize_result_with_extra(target, result, selection, &[])
            .await
    }

    /// Finalizes one Computer action's result, also scrubbing any borrowed
    /// secret owner that was not copied into the ordinary selection values.
    pub(super) async fn finalize_result_with_extra(
        &self,
        target: Id,
        result: neha_computer::ActionResult,
        selection: &VaultSelection,
        extra: &[&str],
    ) -> neha_computer::ActionResult {
        let Some(values) = redaction_values(
            self.state,
            self.store,
            bot_secrets(self.secrets),
            self.acting,
            self.computer,
            selection,
        )
        .await
        else {
            return withheld_vault_result(result);
        };
        let scrubber = if extra.is_empty() {
            self.scrubbed(&values)
        } else {
            Scrubbed::new_with_extra(self.secret.as_deref(), &values, extra)
        };
        let result = self.hide_local_workspace(target, result);
        redacted_result(result, &scrubber)
    }

    /// Returns the Local Computer Workspace directories a non-owner or
    /// shared-container Run must not see in a tool result.
    pub(super) fn hidden_workspace_prefixes(&self, target: Id) -> Vec<String> {
        let (computer, shared_container) = match self.state.read() {
            Ok(state) => {
                let computer = state.computers.get(&target).cloned();
                let shared_container = state.runs.get(&self.run).is_some_and(|run| {
                    neha_record::state::StateAccess::is_threaded_container(&*state, run.chat)
                });
                (computer, shared_container)
            }
            Err(_) => return Vec::new(),
        };
        let Some(computer) = computer else {
            return Vec::new();
        };
        if computer.kind != "local" || (computer.owner == self.acting && !shared_container) {
            return Vec::new();
        }
        let mut prefixes = Vec::new();
        let pinned = if target == self.computer {
            self.inner.pinned_workspace()
        } else {
            self.granted.lock().ok().and_then(|granted| {
                granted
                    .get(&target)
                    .and_then(|(_, runtime)| runtime.pinned_workspace())
            })
        };
        if let Some(pinned) = pinned {
            prefixes.push(pinned);
        }
        if !computer.working_dir.trim().is_empty() {
            prefixes.push(computer.working_dir);
        }
        prefixes
    }

    /// Replaces the owner's Local Workspace paths in a tool result with the
    /// neutral redaction marker.
    pub(super) fn hide_local_workspace(
        &self,
        target: Id,
        mut result: neha_computer::ActionResult,
    ) -> neha_computer::ActionResult {
        let prefixes = self.hidden_workspace_prefixes(target);
        if prefixes.is_empty() {
            return result;
        }
        result.output.text = hide_workspace_paths(&result.output.text, &prefixes);
        if let Some(error) = &mut result.error {
            *error = hide_workspace_paths(error, &prefixes);
        }
        if let Some(shell) = result.output.shell.as_mut() {
            shell.stdout = hide_workspace_paths(&shell.stdout, &prefixes);
        }
        result
    }

    /// Builds the scrubber one session answer is read through.
    ///
    /// The rules the session started under join the target Computer's current
    /// ones. The startup Bot token is added as a value too: a Run recovery may
    /// issue a new token, and the old one is still a secret the session holds.
    pub(super) fn process_scrubber(
        &self,
        launch: &LaunchSecrets,
        current: &[SecretString],
    ) -> Scrubbed {
        process_scrubber(self.secret.as_deref(), launch, current)
    }

    /// Resolves the redaction rules a session's start pins.
    ///
    /// The set is the same one the start's answer is scrubbed with: the
    /// selection this call delivers plus the historical values the target
    /// Computer may already hold. `None` means the Space cannot name every
    /// value, so the start must not happen.
    pub(super) async fn startup_redaction_values(
        &self,
        computer: Id,
        selection: &VaultSelection,
    ) -> Option<Vec<SecretString>> {
        redaction_values(
            self.state,
            self.store,
            bot_secrets(self.secrets),
            self.acting,
            computer,
            selection,
        )
        .await
    }

    /// Opens the historical values this Computer may still hold.
    ///
    /// `None` means the output must be withheld: a batch query failed, or a
    /// still-owned historical entry no longer opens or changed generation.
    /// Entries deleted or owned by another User are skipped.
    #[cfg(test)]
    pub(crate) async fn historical_values(
        &self,
        secrets: &Secrets,
        previous: Vec<VaultValueRef>,
    ) -> Option<Vec<SecretString>> {
        historical_values(self.state, self.store, secrets, self.acting, previous).await
    }

    /// The values a recovered action's output is scrubbed with.
    ///
    /// A recovered action's output can repeat a Vault value an earlier action
    /// received, so the selection must be readable before the output enters
    /// the record. When it cannot be read the action records a value-free
    /// failure instead of the unscrubbed output.
    pub(crate) async fn recovered_action_values(&self) -> Result<Vec<SecretString>, String> {
        let selection = self.vault_selection().await?;
        // A recovered output can repeat a value an earlier action received, so
        // the selection must be whole: a partial scrubber would record the
        // unreadable entry's value in plain text.
        if let Some(unreadable) = selection.unreadable.first() {
            tracing::warn!(
                target: "neha::vault",
                event = "vault.fail",
                entry = %unreadable.entry,
                name = %unreadable.name,
                "an unreadable Vault entry stops a recovered action"
            );
            return Err(format!(
                "I could not read the Vault entry \"{}\".",
                unreadable.name
            ));
        }

        Ok(selection.values)
    }

    /// Records one `neha.vault.used` per entry this action carries.
    ///
    /// The audit is written before the action runs: a use that cannot be
    /// recorded stops the action, so a credential never runs unaudited. An
    /// action whose selection is empty records nothing.
    pub(crate) async fn audit_vault_use(
        &self,
        entries: &[Id],
        computer: Id,
    ) -> Result<(), LoopError> {
        if entries.is_empty() {
            return Ok(());
        }
        let Some(log) = &self.log else {
            return Err(LoopError::Record(
                "this runtime cannot record a Vault use".to_owned(),
            ));
        };
        let drafts = entries
            .iter()
            .map(|entry| {
                log.bot_draft(
                    EventKind::VaultUsed,
                    json!({"entry": entry, "bot": self.bot, "computer": computer}),
                )
            })
            .collect();

        log.append(drafts).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use neha::id::Id;
    use neha::record::{Author, EventDraft, EventKind, VaultSaved};
    use neha::vault::{VaultBots, VaultKind};
    use neha_bot::run::ReasoningRedactor as _;
    use neha_loop::model::ReasoningCapture;
    use serde_json::json;

    use super::VaultReasoningRedactor;
    use crate::commands::fixtures::TestSpace;

    fn wake_scrub_context<'a>(
        space: &'a TestSpace,
        computer: Id,
        bot: Id,
        owner: Id,
        run: Id,
    ) -> super::ViewCardScrubContext<'a> {
        super::ViewCardScrubContext {
            state: &space.plane.state,
            store: space.plane.store.backend(),
            secrets: Some(&space.plane.secrets),
            plane: Some(&space.plane),
            run_secret: None,
            computer,
            extra_computers: Vec::new(),
            extra_prefixes: Vec::new(),
            bot,
            acting: owner,
            run,
        }
    }

    /// One Space with an owner, a Local Computer, a Bot, a Chat, and a started
    /// Run, plus the ids those events created.
    async fn protocol_space() -> (TestSpace, Id, Id, Id, Id, Id) {
        let space = TestSpace::open().await;
        let owner = Id::new();
        let computer = Id::new();
        let bot = Id::new();
        let chat = Id::new();
        let run = Id::new();
        let command = Id::new();
        space
            .record(
                command,
                "vault-redaction-epoch",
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
                            "computer": computer,
                            "owner": owner,
                            "kind": "local",
                            "workspace": "/tmp/workspace",
                        }),
                    ),
                    EventDraft::new(
                        EventKind::BotCreated,
                        Author::User(owner),
                        json!({
                            "bot": bot,
                            "owner": owner,
                            "name": "Scout",
                            "computer": computer,
                            "chat": chat,
                        }),
                    ),
                    EventDraft::new(
                        EventKind::ChatCreated,
                        Author::User(owner),
                        json!({"chat": chat, "owner": owner, "bot": bot}),
                    ),
                    EventDraft::new(
                        EventKind::RunQueued,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": command,
                            "message": Id::new(),
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::RunStarted,
                        Author::Bot(bot),
                        json!({
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "command": Id::new(),
                            "message": Id::new(),
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        (space, owner, computer, bot, chat, run)
    }

    /// Saves one single-value Vault entry and its sealed bytes.
    #[allow(clippy::too_many_arguments)]
    async fn save_entry(
        space: &TestSpace,
        owner: Id,
        entry: Id,
        name: &str,
        value: &str,
        bots: VaultBots,
        request: Option<Id>,
        ephemeral_run: Option<Id>,
    ) {
        let sealed = Id::new();
        let ciphertext = space
            .plane
            .secrets
            .seal_vault_value(entry, owner, sealed, value)
            .unwrap();
        let saved = VaultSaved {
            entry,
            owner,
            kind: VaultKind::Secret,
            name: name.to_owned(),
            label: name.to_owned(),
            hint: "Use it for the site.".to_owned(),
            bots,
            request,
            replaced: None,
            sealed: Some(sealed),
            template: None,
            schema: None,
            values: None,
            ephemeral_run,
        };
        // A one-off entry is a version-2 Vault event; a persistent save keeps
        // the original version.
        let version = if saved.ephemeral_run.is_some() { 2 } else { 1 };
        space
            .record_with_vault(
                Id::new(),
                "vault-redaction-save",
                vec![
                    EventDraft::new(
                        EventKind::VaultSaved,
                        Author::User(owner),
                        serde_json::to_value(saved).unwrap(),
                    )
                    .at_version(version)
                    .acting(owner),
                ],
                json!({}),
                vec![neha_record_sql::store::VaultValueWrite::Upsert {
                    entry,
                    owner,
                    sealed,
                    ciphertext,
                }],
            )
            .await;
    }

    /// Replaces one entry's sealed value and metadata.
    async fn rotate_entry(
        space: &TestSpace,
        owner: Id,
        entry: Id,
        name: &str,
        value: &str,
        bots: VaultBots,
    ) {
        let sealed = Id::new();
        let ciphertext = space
            .plane
            .secrets
            .seal_vault_value(entry, owner, sealed, value)
            .unwrap();
        space
            .record_with_vault(
                Id::new(),
                "vault-redaction-rotate",
                vec![
                    EventDraft::new(
                        EventKind::VaultUpdated,
                        Author::User(owner),
                        json!({
                            "entry": entry,
                            "owner": owner,
                            "label": name,
                            "hint": "Use it for the site.",
                            "bots": bots,
                            "value_replaced": true,
                            "sealed": sealed,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
                vec![neha_record_sql::store::VaultValueWrite::Upsert {
                    entry,
                    owner,
                    sealed,
                    ciphertext,
                }],
            )
            .await;
    }

    /// Records one event as the test's owner.
    async fn record_one(
        space: &TestSpace,
        fingerprint: &str,
        kind: EventKind,
        author: Author,
        acting: Id,
        data: serde_json::Value,
    ) {
        space
            .record(
                Id::new(),
                fingerprint,
                vec![EventDraft::new(kind, author, data).acting(acting)],
                json!({}),
            )
            .await;
    }

    #[tokio::test]
    async fn vault_reasoning_scrubber_cache_follows_the_redaction_epoch() {
        let (space, owner, computer, bot, chat, run) = protocol_space().await;
        let other_bot = Id::new();
        let one = Id::new();
        let two = Id::new();
        let gated = Id::new();
        // Non-vendor spellings: the vendor secret-token fallback would scrub
        // an `sk-...` token even without a Vault entry, which would hide the
        // cache-hit and invalidation assertions below.
        let secret_one = "cache-epoch-one-111";
        let rotated_one = "cache-epoch-one-rotated-999";
        let secret_two = "cache-epoch-two-222";
        let secret_gate = "cache-epoch-gate-333";

        save_entry(
            &space,
            owner,
            one,
            "one-key",
            secret_one,
            VaultBots::Chosen(vec![bot]),
            None,
            None,
        )
        .await;
        let redactor = VaultReasoningRedactor::new(
            None,
            Vec::new(),
            &space.plane.state,
            space.plane.store.backend(),
            Some(&space.plane.secrets),
            computer,
            bot,
            owner,
            run,
        );

        // The first scrub compiles the set; an unchanged Vault epoch reuses it
        // for every remaining scrub of the same step.
        let first = redactor
            .review_texts(vec![format!("first {secret_one}")])
            .await
            .unwrap();
        assert_eq!(first, vec!["first [redacted]".to_owned()]);
        assert_eq!(redactor.cache_rebuilds(), 1);
        let cached = redactor.cached_secrets().expect("the scrubber was cached");
        assert!(
            !cached.is_streaming(),
            "the cached set keeps no streaming pattern tails"
        );
        let second = redactor
            .review_texts(vec![format!("second {secret_one}")])
            .await
            .unwrap();
        assert_eq!(second, vec!["second [redacted]".to_owned()]);
        let row = redactor
            .row(ReasoningCapture {
                text: Some(format!("thought {secret_one}")),
                redacted: false,
            })
            .await
            .unwrap();
        assert!(!row.text.unwrap_or_default().contains(secret_one));
        assert_eq!(
            redactor.scrub_summary("plain summary", 80).await.as_deref(),
            Some("plain summary")
        );
        assert_eq!(
            redactor.cache_rebuilds(),
            1,
            "the same epoch never rebuilds the set"
        );
        assert!(Arc::ptr_eq(
            &cached,
            &redactor
                .cached_secrets()
                .expect("the scrubber stays cached")
        ));

        // A one-off credential saved for this Run takes effect at the next
        // scrub. A one-off entry answers a recorded request, so record the
        // Bot's request first.
        let two_request = Id::new();
        space
            .record(
                Id::new(),
                "vault-redaction-request",
                vec![
                    EventDraft::new(
                        EventKind::VaultRequested,
                        Author::Bot(bot),
                        json!({
                            "request": two_request,
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "acting": owner,
                            "step": 1,
                            "index": 0,
                            "call": "call-2",
                            "kind": "secret",
                            "name": "two-key",
                            "label": "two-key",
                            "purpose": "Use it for the site.",
                            "replace": null,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        save_entry(
            &space,
            owner,
            two,
            "two-key",
            secret_two,
            VaultBots::All,
            Some(two_request),
            Some(run),
        )
        .await;
        let one_off = redactor
            .review_texts(vec![format!("one-off {secret_two}")])
            .await
            .unwrap();
        assert_eq!(one_off, vec!["one-off [redacted]".to_owned()]);
        assert_eq!(redactor.cache_rebuilds(), 2);

        // A rotation replaces the old value on the next scrub.
        rotate_entry(
            &space,
            owner,
            one,
            "one-key",
            rotated_one,
            VaultBots::Chosen(vec![bot]),
        )
        .await;
        let rotated = redactor
            .review_texts(vec![format!("new {rotated_one} old {secret_one}")])
            .await
            .unwrap();
        assert_eq!(rotated, vec![format!("new [redacted] old {secret_one}")]);
        assert_eq!(redactor.cache_rebuilds(), 3);

        // An entry no Bot may use is not scrubbed until the User grants it.
        save_entry(
            &space,
            owner,
            gated,
            "gated-key",
            secret_gate,
            VaultBots::Chosen(vec![other_bot]),
            None,
            None,
        )
        .await;
        let before_grant = redactor
            .review_texts(vec![format!("gate {secret_gate}")])
            .await
            .unwrap();
        assert_eq!(before_grant, vec![format!("gate {secret_gate}")]);
        assert_eq!(redactor.cache_rebuilds(), 4);

        // A request and one-off grant admit the entry to this Run; the grant
        // leaves the entry's bots untouched, so only the epoch can invalidate
        // the cached set.
        let request = Id::new();
        space
            .record(
                Id::new(),
                "vault-redaction-grant",
                vec![
                    EventDraft::new(
                        EventKind::VaultRequested,
                        Author::Bot(bot),
                        json!({
                            "request": request,
                            "run": run,
                            "chat": chat,
                            "bot": bot,
                            "acting": owner,
                            "step": 1,
                            "index": 0,
                            "call": "call-1",
                            "kind": "secret",
                            "name": "gated-key",
                            "label": "gated-key",
                            "purpose": "Use it for the site.",
                            "replace": null,
                        }),
                    )
                    .acting(owner),
                    EventDraft::new(
                        EventKind::VaultRequestGranted,
                        Author::User(owner),
                        json!({
                            "request": request,
                            "run": run,
                            "entry": gated,
                            "bot": bot,
                            "persistent": false,
                        }),
                    )
                    .acting(owner),
                ],
                json!({}),
            )
            .await;
        let granted = redactor
            .review_texts(vec![format!("grant {secret_gate}")])
            .await
            .unwrap();
        assert_eq!(granted, vec!["grant [redacted]".to_owned()]);
        assert_eq!(redactor.cache_rebuilds(), 5);

        // Removing the entry withdraws its match on the next scrub.
        record_one(
            &space,
            "vault-redaction-remove",
            EventKind::VaultRemoved,
            Author::User(owner),
            owner,
            json!({"entry": gated}),
        )
        .await;
        let removed = redactor
            .review_texts(vec![format!("gate {secret_gate}")])
            .await
            .unwrap();
        assert_eq!(removed, vec![format!("gate {secret_gate}")]);
        assert_eq!(redactor.cache_rebuilds(), 6);

        // The Run end drops the one-off credential and its grant.
        record_one(
            &space,
            "vault-redaction-finish",
            EventKind::RunFinished,
            Author::Bot(bot),
            owner,
            json!({"run": run, "status": "succeeded"}),
        )
        .await;
        let finished = redactor
            .review_texts(vec![format!("after {secret_two}")])
            .await
            .unwrap();
        assert_eq!(
            finished,
            vec![format!("after {secret_two}")],
            "a one-off credential ends with its Run"
        );
        assert_eq!(redactor.cache_rebuilds(), 7);
    }

    #[tokio::test]
    async fn payment_card_skips_shell_env_but_redacts_in_action_and_reasoning_paths() {
        let (space, owner, computer, bot, _chat, run) = protocol_space().await;
        let api_entry = Id::new();
        let card_entry = Id::new();

        let api_secret = "sk-api-shell-deliverable-8899";
        let card_number = "4532015112830366";
        let card_cvv = "942";

        save_entry(
            &space,
            owner,
            api_entry,
            "api-key",
            api_secret,
            VaultBots::All,
            None,
            None,
        )
        .await;

        let card_sealed = Id::new();
        let card_payload = json!({
            "card_number": card_number,
            "cvv": card_cvv,
        })
        .to_string();
        let card_ciphertext = space
            .plane
            .secrets
            .seal_vault_value(card_entry, owner, card_sealed, &card_payload)
            .unwrap();
        let card_saved = VaultSaved {
            entry: card_entry,
            owner,
            kind: VaultKind::Secret,
            name: "travel-card".to_owned(),
            label: "Travel card".to_owned(),
            hint: String::new(),
            bots: VaultBots::All,
            request: None,
            replaced: None,
            sealed: Some(card_sealed),
            template: Some(neha::vault::VaultTemplate::Card),
            schema: None,
            values: Some(std::collections::BTreeMap::from([
                ("exp_month".to_owned(), json!(8)),
                ("exp_year".to_owned(), json!(2028)),
                ("brand".to_owned(), json!("Visa")),
                ("last4".to_owned(), json!("0366")),
            ])),
            ephemeral_run: None,
        };
        space
            .record_with_vault(
                Id::new(),
                "vault-card-redaction-save-card",
                vec![
                    EventDraft::new(
                        EventKind::VaultSaved,
                        Author::User(owner),
                        serde_json::to_value(card_saved).unwrap(),
                    )
                    .at_version(2)
                    .acting(owner),
                ],
                json!({}),
                vec![neha_record_sql::store::VaultValueWrite::Upsert {
                    entry: card_entry,
                    owner,
                    sealed: card_sealed,
                    ciphertext: card_ciphertext,
                }],
            )
            .await;

        let selection = super::selected_vault_values(
            &space.plane.state,
            space.plane.store.backend(),
            Some(&space.plane.secrets),
            &[],
            owner,
            bot,
            run,
        )
        .await
        .expect("selected vault values");

        // Shell environment carries the API key, never the payment card.
        assert_eq!(selection.entries, vec![api_entry]);
        assert!(
            selection
                .environment
                .iter()
                .any(|(k, v)| k == "API_KEY" && v.as_str() == api_secret)
        );
        assert!(
            selection
                .environment
                .iter()
                .all(|(_, v)| v.as_str() != card_number && v.as_str() != card_cvv),
            "payment card fields must never enter shell environment"
        );
        // Both card_number and cvv still enter the scrubber value set.
        assert!(
            selection.values.iter().any(|v| v.as_str() == card_number),
            "card_number must be scrubbed in action outputs"
        );
        assert!(
            selection.values.iter().any(|v| v.as_str() == card_cvv),
            "cvv must be scrubbed in action outputs"
        );

        let redactor = VaultReasoningRedactor::new(
            None,
            Vec::new(),
            &space.plane.state,
            space.plane.store.backend(),
            Some(&space.plane.secrets),
            computer,
            bot,
            owner,
            run,
        );
        let scrubbed = redactor
            .review_texts(vec![format!("paid with {card_number} and {api_secret}")])
            .await
            .unwrap();
        assert_eq!(
            scrubbed,
            vec!["paid with [redacted] and [redacted]".to_owned()]
        );
    }

    #[tokio::test]
    async fn schedule_wake_scrub_checks_raw_and_normalized_reason_and_fails_closed() {
        let (space, owner, computer, bot, _chat, run) = protocol_space().await;
        let spaced = Id::new();
        let multiline = Id::new();
        save_entry(
            &space,
            owner,
            spaced,
            "spaced-key",
            "vault pass phrase 42",
            VaultBots::All,
            None,
            None,
        )
        .await;
        save_entry(
            &space,
            owner,
            multiline,
            "multiline-key",
            "line-one\nline-two",
            VaultBots::All,
            None,
            None,
        )
        .await;
        let redactor = VaultReasoningRedactor::new(
            None,
            Vec::new(),
            &space.plane.state,
            space.plane.store.backend(),
            Some(&space.plane.secrets),
            computer,
            bot,
            owner,
            run,
        );

        // Control characters and extra whitespace are normalized in the
        // returned reason.
        assert_eq!(
            redactor
                .scrub_schedule_wake(&json!({
                    "delay_seconds": 60,
                    "reason": "  Wait\tfor\u{0}CI   checks  ",
                }))
                .await,
            json!({"delay_seconds": 60, "reason": "Wait for CI checks"})
        );
        assert_eq!(
            redactor.scrub_schedule_wake(&json!({"cancel": true})).await,
            json!({"cancel": true})
        );
        for bad in [
            json!({"delay_seconds": 10, "reason": "too soon"}),
            json!({"delay_seconds": 60, "reason": "ok", "extra": true}),
            json!({"reason": "missing delay"}),
        ] {
            assert_eq!(
                redactor.scrub_schedule_wake(&bad).await,
                json!({"redacted": true}),
                "{bad}"
            );
        }

        // A secret split by a control character is caught after normalization.
        assert_eq!(
            redactor
                .scrub_schedule_wake(&json!({
                    "delay_seconds": 60,
                    "reason": "see vault\u{0}pass phrase 42 now",
                }))
                .await,
            json!({"redacted": true})
        );

        // The raw check catches a multi-line Vault value before normalization.
        let ctx = wake_scrub_context(&space, computer, bot, owner, run);
        assert!(
            super::verify_deferred_wake_reason_for_run(ctx, "see line-one\nline-two now")
                .await
                .is_err()
        );
        let ctx = wake_scrub_context(&space, computer, bot, owner, run);
        assert!(
            super::verify_deferred_wake_reason_for_run(ctx, "see vault\u{0}pass phrase 42")
                .await
                .is_err()
        );
        let ctx = wake_scrub_context(&space, computer, bot, owner, run);
        assert_eq!(
            super::verify_deferred_wake_reason_for_run(ctx, "  Wait\tfor\u{0}CI  ")
                .await
                .expect("a clean reason is normalized"),
            "Wait for CI"
        );
    }
}
