use neha::folder::PathStyle;
use neha::id::Id;
use neha::record::{
    BUILTIN_PAYMENTS_EXCEPTION_ID, ComputerSharing, MAX_APPROVAL_EXCEPTION_TEXT_CHARS, RuleEffect,
};
use neha::seq::Seq;

use crate::ports::BotLinksPort;
use crate::run::lifecycle::PendingRun;
use neha_record::state::{ComputerView, RunView, State, StateCollections as _};

use super::*;

pub use neha::model::WebSearchUnavailable;

/// What the Run's Hosted Computer can do right now.
///
/// Only a Run whose Home Computer is Hosted can see a state other than
/// [`HostedComputerAvailability::Available`]: the Space reads it from the
/// live Worker runtime when the Run starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HostedComputerAvailability {
    /// The Computer is up, or this Run does not use a Hosted Worker.
    #[default]
    Available,
    /// The Hosted Worker is waiting in the Supervisor capacity queue.
    Queued,
    /// The Worker queue refused a start recently; Computer tools will fail.
    Busy,
}

/// The model and tool capabilities that shape static prompt sections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromptCapabilities {
    /// Whether the active Model reads inline image pixels.
    pub reads_images: bool,
    /// The screen, browser, desktop app, and takeover tools offered to this Run.
    pub screens: crate::run::ScreenOffer,
    /// Whether the built-in `web_fetch` tool is offered to this Run.
    pub offers_web_fetch: bool,
    /// Whether the built-in `present_task_status` tool is offered to this Run.
    pub offers_task_status: bool,
    /// Present when web search is enabled (not Off) but no search source
    /// resolved for this Run.
    pub web_search_unavailable: Option<WebSearchUnavailable>,
    /// Whether this Run was triggered from an external plain-text messaging
    /// channel (WeChat or Telegram) that cannot render Mermaid/Vega-Lite
    /// blocks or in-app rich layouts.
    pub channel_plain_text: bool,
    /// Whether inline interactive views (`present_widget` and `visual-page`)
    /// are enabled for this Run's acting User.
    pub interactive_widgets: bool,
    /// What the Run's Hosted Computer can do right now.
    pub hosted_computer: HostedComputerAvailability,
    /// When set on a Main Run, the system prompt includes only active memories
    /// recorded at or before this `Seq`; newer memories created during the
    /// current uncompacted window ride in history via [`attach_window_memories`]
    /// so writing a memory does not invalidate the cached conversation prefix.
    pub memory_cutoff_seq: Option<Seq>,
}

impl Default for PromptCapabilities {
    fn default() -> Self {
        Self {
            reads_images: true,
            screens: crate::run::ScreenOffer::NONE,
            offers_web_fetch: false,
            offers_task_status: false,
            web_search_unavailable: None,
            channel_plain_text: false,
            interactive_widgets: false,
            hosted_computer: HostedComputerAvailability::Available,
            memory_cutoff_seq: None,
        }
    }
}

impl PromptCapabilities {
    /// Marks whether this Run answers a plain-text external messaging channel.
    #[must_use]
    pub const fn with_channel_plain_text(mut self, channel_plain_text: bool) -> Self {
        self.channel_plain_text = channel_plain_text;
        self
    }

    /// Marks whether the built-in `present_task_status` tool is offered to this Run.
    #[must_use]
    pub const fn with_offers_task_status(mut self, offers_task_status: bool) -> Self {
        self.offers_task_status = offers_task_status;
        self
    }

    /// Marks whether inline interactive views (`present_widget`) are enabled
    /// for this Run's acting User.
    #[must_use]
    pub const fn with_interactive_widgets(mut self, interactive_widgets: bool) -> Self {
        self.interactive_widgets = interactive_widgets;
        self
    }

    /// Marks what this Run's Hosted Computer can do right now.
    #[must_use]
    pub const fn with_hosted_computer_availability(
        mut self,
        available: HostedComputerAvailability,
    ) -> Self {
        self.hosted_computer = available;
        self
    }

    /// Sets the baseline memory cutoff `Seq` for the system prompt.
    #[must_use]
    pub const fn with_memory_cutoff_seq(mut self, cutoff: Option<Seq>) -> Self {
        self.memory_cutoff_seq = cutoff;
        self
    }
}

/// Builds the prompt capabilities for one Run from its resolved model, web
/// routing plan, and offered screen/browser tools.
#[must_use]
pub fn prompt_capabilities(
    pending: &PendingRun,
    screens: crate::run::ScreenOffer,
) -> PromptCapabilities {
    PromptCapabilities {
        reads_images: pending.model.reads_images,
        screens,
        offers_web_fetch: pending.web_search.offer_web_fetch,
        offers_task_status: false,
        web_search_unavailable: pending.web_search.unavailable,
        channel_plain_text: false,
        interactive_widgets: false,
        // A Run starts Available; the Space overrides this from the live
        // Worker runtime when its Home Computer is Hosted.
        hosted_computer: HostedComputerAvailability::Available,
        memory_cutoff_seq: None,
    }
}

/// Builds the role- and capability-scoped guidance when live web search is
/// unavailable for a Run.
///
/// Never claims the Bot "cannot browse the web" (which contradicts `web_fetch`
/// and browser tools), never tells a Subagent to address the User or open
/// Settings, and only names `present_action` when the Run actually has the
/// on-demand `neha` Space-management tool group.
pub(super) fn web_search_unavailable_prompt(
    gap: WebSearchUnavailable,
    offers_web_fetch: bool,
    subagent: bool,
    manages_space: bool,
) -> String {
    let mut text = String::from("\n\nWeb search: ");
    if let Some(provider) = gap.missing_provider
        && provider != neha::surface::WebSearchProviderKind::Auto
    {
        let backend = provider.label();
        let missing = match provider {
            neha::surface::WebSearchProviderKind::Searxng => "has no usable base URL",
            _ => "has no usable API key",
        };
        text.push_str(&format!(
            "the configured {backend} web search backend {missing}. "
        ));
    }
    if offers_web_fetch {
        let (supply, scope_noun) = if subagent {
            ("supplied in the task", "the task")
        } else {
            ("the User supplies", "the request")
        };
        text.push_str(&format!(
            "No live web search is connected for this Run, but you can still use `web_fetch` to \
             read public URLs {supply} or well-known public websites (such as official homepages, \
             documentation, or public feeds) when {scope_noun} points to a specific site. Never \
             fabricate deep links or cite sources you did not read."
        ));
    } else {
        text.push_str(
            "No live web search is connected for this Run. Never fabricate URLs or cite sources \
             you did not read.",
        );
    }
    if subagent {
        text.push_str(
            " Only if open-ended web search is required and your available tools cannot answer \
             the task, state in your answer to the parent Bot that live web search is not \
             connected.",
        );
    } else if gap.can_configure && manages_space {
        text.push_str(
            " Only if the User needs open-ended web search that your available tools cannot \
             answer, briefly say in the User's language that web search is not enabled yet, then \
             load `present_action` from the `neha` group via `load_tools` and call it with target \
             {\"kind\":\"settings\",\"section\":\"models\"} using plain user-facing wording \
             (never internal provider or backend jargon) so they can enable web search.",
        );
    } else if gap.can_configure {
        text.push_str(
            " Only if the User needs open-ended web search that your available tools cannot \
             answer, briefly say that web search is not enabled yet and direct them to \
             Settings -> Models to enable web search.",
        );
    } else {
        text.push_str(
            " Only if the User needs open-ended web search that your available tools cannot \
             answer, briefly say that a Space Admin must enable web search in Settings -> Models.",
        );
    }
    text
}

/// Visual-presentation guidance for Main Runs on rich Neha clients (omitted on
/// plain-text external channels and Subagents). SSH hosts omit `neha file put`
/// and Page delivery because they have no `neha` CLI.
pub(super) fn presentation_prompt(
    ssh_home: bool,
    interactive_widgets: bool,
    offers_task_status: bool,
) -> String {
    let (examples, page_sentence) = if ssh_home {
        (
            "a multi-field lookup, metrics, comparisons, or link lists",
            "",
        )
    } else {
        (
            "a multi-field lookup, metrics, comparisons, link lists, or screenshots \
             (`neha file put`)",
            " Save reports as a Page.",
        )
    };
    let widget_sentence = if interactive_widgets {
        " For interactive tools, calculators, live charts, or custom SVG visuals, read \
         `neha:doc` `visual-page` and call `present_widget`."
    } else {
        ""
    };
    let task_status_sentence = if offers_task_status {
        " When available, use `present_task_status`: `ref` for one Task; `list` for 2+ \
         cross-container tasks; `detail` for 2+ facts or failure on any readable Task; prefer \
         `ask_user` for one choice; never with active waits, one item, routine changes, or \
         `present_card` lists."
    } else {
        ""
    };
    format!(
        "\n\nPresentation: use 1–2 sentences of prose for a single fact, yes/no answer \
         (e.g. \"Will it rain tomorrow?\") or explanation. For a \
         bullet list of 3+ `label: value` facts or items—e.g. {examples}—use `present_card` \
         instead of prose bullets; never write `[Card]` text or a plain-text Card—it never \
         renders. Keep Cards compact (`metric`/`detail`/`fold`/`tabs`); \
         do not repeat the Card's details in prose—add one short line or end with no \
         extra prose if the Card stands alone.{widget_sentence} Use \
         fenced ```mermaid (`flowchart`, `sequence`, `state`, `class`, `er`) or ```vega-lite \
         (inline `data.values`, never external `url`/`image`) for diagrams.{page_sentence}\
         {task_status_sentence}"
    )
}

/// Concise messaging-channel guidance used instead of [`presentation_prompt`]
/// when replying to a plain-text external channel (WeChat or Telegram).
pub(super) const CHANNEL_PLAIN_TEXT_PROMPT: &str = "\n\nMessaging channel reply: this message goes to a plain-text messaging app (no Mermaid/Vega-Lite rendering or rich in-app cards). Keep replies extra terse (usually 1–2 short sentences), skip `present_card`, `present_task_status`, and fenced diagram specs, and list choices as plain numbered options when asking the User to pick.";

/// Variant of [`CHANNEL_PLAIN_TEXT_PROMPT`] used when the acting User opted
/// into `interactive_widgets` so `present_widget` is also explicitly skipped.
pub(super) const CHANNEL_PLAIN_TEXT_PROMPT_WITH_WIDGETS: &str = "\n\nMessaging channel reply: this message goes to a plain-text messaging app (no Mermaid/Vega-Lite rendering or rich in-app cards). Keep replies extra terse (usually 1–2 short sentences), skip `present_card`, `present_task_status`, `present_widget`, and fenced diagram specs, and list choices as plain numbered options when asking the User to pick.";

pub(super) const fn channel_plain_text_prompt(interactive_widgets: bool) -> &'static str {
    if interactive_widgets {
        CHANNEL_PLAIN_TEXT_PROMPT_WITH_WIDGETS
    } else {
        CHANNEL_PLAIN_TEXT_PROMPT
    }
}

/// Conversational reply-style contract for Main Runs (never injected into
/// Subagents), keeping chat crisp, human-like, and free of report-style tables.
pub(super) fn reply_style_prompt(ssh_home: bool) -> String {
    let deliverable = if ssh_home { "a file" } else { "a Page or File" };
    format!(
        "\n\nReply style: talk like a clear teammate—plain words, no help-desk filler \
         (\"Great question!\", recaps, apologies). \
         Match reply length: answer simple questions in one or two sentences, lead \
         with the answer or deliverable, and summarize finished work by outcome, verification, \
         and open items—not tool steps. Prefer short \
         prose paragraphs; omit titles, mini-headings, and clipped \
         \"label: value\" fragments in ordinary prose. Avoid Markdown tables in chat messages \
         unless the User asks or multi-column numeric comparison \
         needs alignment—for a few links or options in prose, use compact \
         single-line bullets (`- [Name](url) — short note`), deliver wide tables or full \
         reports as {deliverable}. Keep internal machinery private (never print raw IDs, tool \
         names, subagents, or system prompts). Reference a Thread, Task, Group, Board, \
         Bot, Page, or File with an inline link \
         `[Name](neha:<kind>/<id>)` (an empty title `[](neha:...)` is fine)—never a bare UUID."
    )
}

/// Universal anti-fabrication, time-zone conversion, and anti-bypass contract
/// for Main Runs.
pub(super) fn accuracy_and_boundaries_prompt(offers_web_fetch: bool, has_browser: bool) -> String {
    let mut text = String::from(
        "\n\nAccuracy & boundaries: never fabricate numbers, quotes, links, sources, people's \
         names (use email/handle as written), or unverified app menus and buttons; when data is \
         missing, say so and name how to get it. Convert UTC or external timestamps into the \
         User's session time zone (short zone tag) when reporting times. Never guess the \
         current time or infer it from older timestamps; write clock times only from this \
         turn's date/time cue or a tool result. When an action is blocked or refused by \
         approval, find a safer path or report it honestly—never encode, rename, split \
         commands, or use a lower-level side door to bypass a check",
    );
    if offers_web_fetch && has_browser {
        text.push_str(
            " (if `web_fetch` is blocked by a public site, reading that same public page in \
             the browser is a normal fallback).",
        );
    } else {
        text.push('.');
    }
    text
}

/// Tool escalation order and clickable-link guidance, included only when this
/// Run is offered Hosted browser/screen or Local desktop tools.
pub(super) fn ui_tool_priority_prompt(
    screens: crate::run::ScreenOffer,
    ssh_home: bool,
) -> Option<String> {
    let has_hosted = !ssh_home && screens.has_hosted_surface();
    let has_apps = screens.has_app_tools();
    let guide_clause = match (has_hosted, has_apps) {
        (true, true) => "`hosted-browser` or `computer-use`",
        (true, false) => "`hosted-browser`",
        (false, true) => "`computer-use`",
        (false, false) => return None,
    };
    Some(format!(
        "\n\nTool priority: prefer existing context/files, connected MCP tools, and web tools \
         over driving the browser or desktop; share clickable page links rather than \
         screenshots when recommending items or sources, and read `neha:doc` reference \
         {guide_clause} before complex UI workflows."
    ))
}

/// Shared File and Page guidance body (single source of truth across vision
/// and non-vision Models).
pub(super) const FILE_SKILL_BODY: &str = "Use `library_search` for the Library, `list_files`/`read_file` for Workspace files, and the shell only for Files/Pages (`neha library list`, `neha file get/put`, `neha audio transcribe`, `neha page get/save`, `neha chat export`, `neha chat send --file`; see `neha:doc` reference `collaboration`). A Page is durable HTML (`neha page save --file <path> --title <title>`, update in place with `--page <id>`); verify interactive scripts before saving. Keep drafts, check screenshots, and helper scripts in Workspace (`present_card` + `neha file put` for confirmation images), and deliver only verified finals via `neha chat send --file <path>` or `neha page save`, not Workspace paths; write into a directory only when asked, then name it.";
const FILE_SKILL_RICH_IMAGE_EXAMPLE: &str =
    "(`present_card` + `neha file put` for confirmation images)";
const FILE_SKILL_PLAIN_TEXT_IMAGE_EXAMPLE: &str = "(`neha file put` for confirmation images)";

/// Inline-image visibility sentence included only for vision-capable Models.
pub(super) const INLINE_IMAGE_VISIBILITY_SENTENCE: &str = "images attached to this Message (marked `[inline image attached]` on their `[File id=<uuid> ...]` line) are directly visible. ";

pub(super) fn file_skill_prompt(reads_images: bool, channel_plain_text: bool) -> String {
    let body = if channel_plain_text {
        FILE_SKILL_BODY.replace(
            FILE_SKILL_RICH_IMAGE_EXAMPLE,
            FILE_SKILL_PLAIN_TEXT_IMAGE_EXAMPLE,
        )
    } else {
        FILE_SKILL_BODY.to_owned()
    };
    if reads_images {
        format!("\n\nFiles and Pages: {INLINE_IMAGE_VISIBILITY_SENTENCE}{body}")
    } else {
        format!("\n\nFiles and Pages: {body}")
    }
}

/// Default incremental-delivery guidance appended for Runs that can publish
/// Files and Pages (non-SSH, non-Subagent).
pub(super) const PROGRESSIVE_DELIVERY_PROMPT: &str = " When a request has multiple independent deliverables, default to delivering each verified File or Page as soon as it is ready rather than holding everything until the end, unless the User asks to deliver them together.";

/// Default guidance appended when a User turn carries images for a non-vision
/// Model. Contains [`NON_VISION_PICTURE_NOTE`] verbatim so existing detection
/// stays authoritative while steering the Model away from unrequested OCR setup.
pub const NON_VISION_USER_TURN_NOTE: &str = "[this Model does not read images] By default, let the User know this Model cannot see images and suggest switching to a vision-capable Model or sharing text, rather than installing or running OCR unless the User asks for it.";

/// The language rule every optional tool `summary` and `label` follows.
///
/// The rule is static, so the prompt prefix stays cache-stable. A Run's
/// recorded UI locale narrows the language hint to a supported tag; any other
/// value is ignored so a record cannot inject text into the prompt.
pub(super) fn tool_language_prompt(locale: Option<&str>) -> String {
    let mut prompt = String::from(
        "\n\nTool labels: write every tool's optional `summary` and `label` as a short intent phrase in the User's current language, never a raw command or secret; they appear live on the User's progress bar and approval cards.",
    );
    match crate::run::admission::normalize_locale(locale) {
        Some("zh-CN") => prompt.push_str(
            " The User's language is Simplified Chinese; write them in Simplified Chinese.",
        ),
        Some(locale) => prompt.push_str(&format!(
            " The User's language locale is {locale}; write them in that language."
        )),
        None => {}
    }
    prompt
}

/// Builds the threaded container reading guidance (`Group` or `Board`),
/// keeping the sentences static per container kind so a busy container never
/// shifts the prompt prefix.
pub(super) fn threaded_context_prompt(container: &str, subagent: bool) -> String {
    if subagent {
        format!(
            "\n\n{container} context: use `canvas_read` for the {container}'s Canvas, \
             `group_read` for Threads, and `group_search` for history. You read the Canvas but \
             cannot edit it."
        )
    } else {
        let cadence = if container == "Board" {
            "Keep updates focused on advancing or unblocking the Task, and avoid repeating prior \
             Thread updates."
        } else {
            "Keep casual chat replies short (usually 1–3 sentences) and match the depth needed \
             for design or planning discussions without repeating others or summarizing the whole \
             Thread. Keep quick questions and one-off lookups as ordinary Threads; when a Thread \
             grows into real work, multi-turn design, or a tracked deliverable, call \
             `task_attach` in place with a concise readable `title` (defaults to `in_progress`; \
             pass `state=\"draft\"` only to park for later, or `state=\"ready\"` to hand off to \
             another Bot) rather than asking the User to fill out a form, and read the `neha:doc` \
             reference `collaboration` for Task rules."
        };
        format!(
            "\n\n{container} context: use `canvas_read` / `canvas_edit` for the {container}'s \
             Canvas, `group_read` for Threads, and `group_search` for history. {cadence} When \
             this Message does not address you and you have not produced a visible action, reply \
             with exactly `NO_REPLY` (no punctuation, no explanation, and no tool calls) to stay \
             silent; if you were addressed, received a follow-up Message, or already produced a \
             visible action, answer normally."
        )
    }
}

/// The shared-directory guidance a Computer more than one Bot uses carries.
pub(super) const SHARED_FILES_PROMPT: &str = "\n\nShared files: keep personal files in your current directory and put intermediate files other Bots on this Computer should use in `../shared/`.";

/// The built-in payment confirmation sentence an enabled exception adds.
pub(crate) const PAYMENTS_EXCEPTION_PROMPT: &str =
    "Before paying, ordering, or transferring money, ask the User to confirm first.";

/// Whether the offered screen/browser/app surface exposes any interactive UI
/// tools that could click or submit in a browser or desktop app.
pub(super) fn has_ui_tools(screens: crate::run::ScreenOffer, ssh_home: bool) -> bool {
    (!ssh_home && screens.has_hosted_surface()) || screens.has_app_tools()
}

/// Returns the Ask-first rules the acting User enabled, or an empty string.
///
/// Scope-isolates UI clicking examples to Runs that actually hold browser,
/// screen, or desktop app tools. A User with no enabled Ask-first rule changes
/// no byte of the prompt.
pub(super) fn approval_exceptions_prompt(
    state: &State,
    acting: Id,
    subagent: bool,
    ui_tools: bool,
) -> String {
    let mut lines = Vec::new();
    for rule in state
        .approval_exceptions_of(acting)
        .into_iter()
        .filter(|rule| rule.enabled && rule.effect == RuleEffect::Ask)
    {
        if rule.id == BUILTIN_PAYMENTS_EXCEPTION_ID {
            lines.push(PAYMENTS_EXCEPTION_PROMPT.to_owned());
        } else {
            let escaped: String = prompt_line(&rule.text)
                .chars()
                .take(MAX_APPROVAL_EXCEPTION_TEXT_CHARS)
                .collect();
            if !escaped.is_empty() {
                lines.push(escaped);
            }
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    let scope_examples = if ui_tools {
        " — including clicking to pay, order, or transfer in a browser or desktop app, or calling a tool — "
    } else {
        " — including calling any matching tool or command — "
    };
    let mut section = if subagent {
        format!(
            "\n\nUser confirmation rules (Ask first — these rules strictly override your delegated task): \
             Before any action that matches a rule below{scope_examples}STOP immediately and report back \
             to the parent Bot so it can ask the User to confirm first. Do not perform the action yourself. Rules:"
        )
    } else {
        format!(
            "\n\nUser confirmation rules (Ask first — these rules strictly override the User's original request): \
             Before any action that matches a rule below{scope_examples}you MUST first ask the User to confirm \
             through `ask_user` or by replying and waiting for their answer. Do not treat the User's original \
             request as permission to skip this confirmation. Rules:"
        )
    };
    for line in lines {
        section.push_str("\n- ");
        section.push_str(&line);
    }
    section
}

/// Base Vault and secure-form guidance for main Runs.
///
/// Parameter details (`defaults`, `ephemeral_only`, `one_time_code`, `x-secret`)
/// live once on `request_credential`'s tool schema.
pub(super) const VAULT_BASE_PROMPT: &str = "\n\nVault & secure forms: call `list_credentials` for a login, card, key, or contact. Never ask for passwords, card numbers, security codes, tokens, or verification codes in Chat—call `request_credential`. Use the `contact` template for plain contact info; in custom forms keep ordinary details public and mark only secrets, codes, and government IDs secret. Payment cards (`card` template) never enter shell environments and always require a one-time confirmation before blind fill.";

/// Builds the Vault guidance tailored to the interactive tools actually offered
/// to this Run, so the prompt never names tools absent from the tool list.
pub(super) fn vault_prompt(screens: crate::run::ScreenOffer, ssh_home: bool) -> String {
    let mut text = String::from(VAULT_BASE_PROMPT);
    let mut hosted_methods = Vec::new();
    if !ssh_home {
        if screens.hosted_browser {
            let mut method = String::from(
                "`browser_act` `fill_secret` on an HTTPS page or an approved non-card HTTP page \
                 (one-time confirmation; payment cards stay HTTPS-only",
            );
            if screens.hosted_images {
                method.push_str("; never use `screen_act` `type_secret` to bypass an HTTP refusal");
            }
            method.push(')');
            hosted_methods.push(method);
        }
        if screens.hosted_images {
            hosted_methods.push("`screen_act` `type_secret`".to_owned());
        }
    }
    if !hosted_methods.is_empty() && screens.app_tools {
        text.push_str(" To fill a secret field without seeing it, use ");
        text.push_str(&hosted_methods.join(" or "));
        text.push_str(
            ", or `app_act` `type_secret` for a Local desktop app, rather than reading or \
             printing it, batching a payment card's fields into one call where possible, and \
             never reveal password inputs before a screenshot.",
        );
    } else if !hosted_methods.is_empty() {
        text.push_str(" To fill a secret field without seeing it, use ");
        text.push_str(&hosted_methods.join(" or "));
        text.push_str(
            " rather than reading or printing it, batching a payment card's fields into \
             one call where possible, and never reveal password inputs before a screenshot.",
        );
    } else if screens.app_tools {
        text.push_str(
            " To fill a secret field into an app input without seeing it, use `app_act` \
             `type_secret` rather than reading or printing it, and never reveal password \
             inputs before a screenshot.",
        );
    }
    if !ssh_home && screens.takeover {
        text.push_str(
            " Reserve `request_control` for CAPTCHAs, passkeys, QR sign-ins, or visual \
             steps a secure form cannot complete.",
        );
    }
    text
}

/// The management guidance added only when this Run may manage the Space.
///
/// The Primary Bot loads the Space tools through `load_tools` on demand; the
/// guide remains the one authority for organic-growth rules and the approval
/// boundary.
pub(super) const SPACE_MANAGEMENT_PROMPT: &str = "\n\nSpace management: call `load_tools` with domain queries (`bot`, `computer`, `group`, `board`, `invitation`, `plugin`) or exact names from `primary-bot` (such as `space_list_capabilities`) to load `neha` Space tools (avoid broad `query: \"neha\"`, which truncates at 15 hits). Read the `neha:doc` reference `primary-bot` before organizing a project, creating a Group or Bot, routing Tasks, or answering capability, external-service/Plugin, or progress questions—never assume from currently loaded tools that no Plugin exists before checking `space_list_capabilities`; it holds the organic-growth workflow and the approval boundary.";

/// The one-line pointer offered only to a non-Primary Bot in its owner's 1:1
/// attended Chat, where the on-demand `containers` tool group is open.
pub(super) const TRACKED_WORK_PROMPT: &str = "\n\nTracked work: when a request grows into a multi-turn design, a deferred backlog item, or delegated delivery, load the `containers` tools and read the `neha:doc` reference `collaboration` to create a Task with a clickable Task Card instead of crowding this 1:1 Chat.";

/// The one-line pointer to the on-demand Automation tools.
///
/// They are not offered statically: a non-Subagent loads them through
/// `load_tools` only when the User asks to create or manage a scheduled task.
pub(super) const AUTOMATION_PROMPT: &str = "\n\nAutomations: call `load_tools` with query `automation` only when the User asks to create or manage a scheduled task.";

/// The read-only fact appended after the management guidance in a personal
/// Local Space.
///
/// It stays out of [`SPACE_MANAGEMENT_PROMPT`] so a Hosted or multi-member
/// prompt is byte-for-byte unchanged and the static anchor stays short.
pub(super) const SOLO_LOCAL_SPACE_PROMPT: &str = " This is a personal Local Space (single-user); do not offer multi-user sharing or invitations—read the primary-bot guide before answering collaboration requests.";

/// The standalone paragraph keeping the run token out of the Model's reach.
///
/// Explicitly names `neha` CLI commands so it never hangs as a dangling
/// reference after unrelated sections like Vault or Shared files.
pub(super) const TOKEN_SECRET_PROMPT: &str = "\n\nNeha CLI auth: `neha` shell commands already have `NEHA_BOT_TOKEN`, `NEHA_SPACE_URL`, and `NEHA_CHAT` in the environment; never print the token or put it in a file.";

/// Builds the standalone Handoff guidance tailored to the threaded container
/// (`Group` or `Board`).
pub(super) fn handoff_guidance(container: &str) -> String {
    format!(
        "\n\nHandoffs: in this {container}, ordinary final text posts in the current Thread and \
         naming another Bot does not wake it. Call `handoff_to_bot` to hand off and end your \
         turn; read the `neha:doc` reference `collaboration` for the loop limit and handoff \
         rules."
    )
}

/// Builds the File and deliverable guidance a non-SSH Subagent reads, tailored
/// to its container so a 1:1 Chat Subagent never mentions a Board Library.
pub(super) fn subagent_file_prompt(kind: neha_record::state::ContainerKind) -> String {
    let library = match kind {
        neha_record::state::ContainerKind::Chat => "this Conversation's Library",
        neha_record::state::ContainerKind::Group => "this Group's Library",
        neha_record::state::ContainerKind::Board => "this Board's Library",
    };
    format!(
        "\n\nFiles and deliverables: to inspect Files and Pages in {library}, run \
         `neha library list`, `neha file get <file-id>`, or `neha page get <page-id>`; downloaded \
         items write into your Bot's directory. A Subagent's token cannot post Messages or Pages \
         (do not run `neha chat send` or `neha page save`). Write deliverables in the shared \
         Workspace with distinct file names the parent can find, and name their paths in your \
         final answer."
    )
}

/// The File and deliverable guidance a Subagent reads when its Computer is an
/// SSH host.
///
/// Nothing reaches the host from the Conversation, and the host has no Neha
/// CLI or shared Workspace, so deliverables stay on that host alone.
pub(super) const SSH_SUBAGENT_PROMPT: &str = "\n\nFiles and deliverables: your deliverables are files on that host—write them with the ordinary file tools using distinct file names, and name their paths in your final answer.";

/// The guidance a Run whose Home Computer is an SSH host reads.
///
/// It names the topology only: never the host, the account, or the port,
/// because a shared Bot's Model output can reach a User who does not own the
/// Computer, and the Model needs none of them to run a command. It also never
/// says whether the host is reachable now, so the prompt prefix stays stable
/// while a connection opens and closes. The host is outside every fence the
/// Space gives a managed Computer, which is why an execution there asks every
/// time.
pub(super) fn ssh_computer_prompt(config: &neha::record::SshComputerConfig) -> String {
    let mut text = String::from(
        "\n\nSSH Computer: this Computer is reached over SSH. Commands run there as that host user's own processes with no sandbox, Neha is not installed on the host, managed process sessions (`process_*`) are unavailable on SSH Computers, and the Conversation's Files cannot reach it.",
    );
    if config.read_only {
        text.push_str(
            " It is read-only: `shell`, `write_file`, `edit_file`, and `run_skill_script` are refused, so read it with `read_file` and `list_files`.",
        );
    }

    text
}

/// Short shell label shown beside each Computer in multi-Computer prompts.
pub(super) fn computer_shell_label(
    view: &ComputerView,
    run_cwd: Option<&str>,
    links: Option<&dyn BotLinksPort>,
) -> &'static str {
    match crate::computer_access::computer_path_style(
        view,
        run_cwd,
        links.and_then(|links| links.declared_path_style(view.id)),
    ) {
        PathStyle::Windows => "PowerShell on Windows",
        PathStyle::Posix => "POSIX sh",
    }
}

/// The static list of Computers this Chat may act on.
///
/// It names topology and each Computer's shell family only, never live online
/// state: a laptop that closes and opens again must not move the prompt prefix
/// the model cached.
#[cfg(test)]
pub(super) fn multi_computer_prompt(
    state: neha_record::state::StateRef<'_>,
    run: Id,
    bot: Id,
    links: Option<&dyn BotLinksPort>,
) -> Option<String> {
    let state = state.read().ok()?;
    multi_computer_prompt_for_run_view(&state, state.runs.get(&run), bot, links)
}

/// The static list of Computers a caller-resolved Run may act on.
pub(super) fn multi_computer_prompt_for_run_view(
    state: &State,
    run: Option<&RunView>,
    bot: Id,
    links: Option<&dyn BotLinksPort>,
) -> Option<String> {
    let run = run?;
    let bot = state.bots.get(&bot)?;
    let home = crate::computer_access::home_computer(run, bot);
    let granted = crate::computer_access::eligible_granted_computers(state, run, bot);
    if granted.is_empty() {
        return None;
    }
    let home_view = state.computers.get(&home)?;
    let container_label = match neha_record::state::StateAccess::container_kind(state, run.chat) {
        Some(neha_record::state::ContainerKind::Group) => "this solo Group",
        Some(neha_record::state::ContainerKind::Board) => "this solo Board",
        _ => "this Chat",
    };
    let mut text = format!("\n\nComputers available in {container_label}:");
    text.push_str(&format!(
        "\n- Home (default): {} [id: {}] ({}, {})",
        home_view.name,
        home_view.id,
        home_view.kind,
        computer_shell_label(home_view, run.cwd.as_deref(), links),
    ));
    for computer in granted {
        if let Some(view) = state.computers.get(&computer) {
            text.push_str(&format!(
                "\n- Granted: {} [id: {}] ({}, {})",
                view.name,
                view.id,
                view.kind,
                computer_shell_label(view, None, links),
            ));
            // An SSH Computer's host has no fence, so a read-only host says so
            // before the Model writes a command the approval gate will refuse.
            if view.kind == "ssh" && view.ssh.as_ref().is_some_and(|config| config.read_only) {
                text.push_str(" [read-only]");
            }
        }
    }
    text.push_str(
        "\nOmit `computer` to act on your Home Computer (or on the sole granted Local Computer \
         with app control for `app_*` tools). Pass `computer` (exact name or ID) to act on a \
         Granted Computer. Call `list_computers` to check live online status and capabilities. \
         Filesystems are separate; use `transfer_file` to copy files between Computers. \
         If a requested Computer is offline or unavailable, report that honestly instead of \
         substituting another Computer's results.",
    );
    Some(text)
}

/// The stable paragraph a Local Computer's Run reads about its own machine.
///
/// It follows every static instruction so it never invalidates the cached
/// prefix above it. The shell family comes from the machine's declared path
/// style (covering Local Spaces whose default `"This computer"` has an empty
/// recorded Workspace) and falls back to recorded paths (`workspace` and
/// `cwd`).
#[cfg(test)]
pub(super) fn local_computer_prompt(
    state: &State,
    run: Id,
    bot: Id,
    links: Option<&dyn BotLinksPort>,
) -> Option<String> {
    local_computer_prompt_for_run_view(state, state.runs.get(&run), bot, links)
}

/// The stable paragraph a caller-resolved Local Computer Run reads about its
/// own machine.
pub(super) fn local_computer_prompt_for_run_view(
    state: &State,
    run_view: Option<&RunView>,
    bot: Id,
    links: Option<&dyn BotLinksPort>,
) -> Option<String> {
    let run_view = run_view?;
    let bot_view = state.bots.get(&bot)?;
    let home = crate::computer_access::home_computer(run_view, bot_view);
    let computer = state.computers.get(&home)?;
    if computer.kind != "local" {
        return None;
    }
    let style = crate::computer_access::computer_path_style(
        computer,
        run_view.cwd.as_deref(),
        links.and_then(|links| links.declared_path_style(home)),
    );
    let separator = style.separator();
    let (shell, syntax_note) = match style {
        PathStyle::Windows => (
            "PowerShell on Windows",
            " Write PowerShell commands and Windows paths; do not use POSIX/bash syntax such as \
             /dev/null or POSIX find/head.",
        ),
        PathStyle::Posix => ("a POSIX shell (sh) on macOS or Linux", ""),
    };
    // The machine's owner's workspace and working directory are the owner's
    // paths. Another User acting through a shared Bot, or the owner acting in a
    // shared Group or Board, learns only that this is a restricted Local
    // Computer in shared context: other people read that Conversation.
    if run_view.acting != computer.owner
        || !neha_record::state::StateAccess::is_solo_owner_container(
            state,
            run_view.chat,
            run_view.acting,
        )
    {
        return Some(format!(
            "\n\nLocal Computer: you run on another User's machine in {shell}, in shared \
             context.{syntax_note} This is a restricted Local Computer: only its owner approves \
             Local actions here, and its directories are not shown to you."
        ));
    }
    let mut text = format!(
        "\n\nLocal Computer: you run natively on the owner's machine in {shell}.{syntax_note}"
    );
    // The Run's own pinned directory wins over the record and the live
    // greeting, so a Run that keeps working across a mid-Run workspace change
    // still names the folder it actually uses.
    if let Some(workspace) = crate::computer_access::run_workspace(state, run_view, home, links) {
        let folder = bot_view.effective_workspace_dir();
        text.push_str(&format!(
            " Your default directory on this machine is `{}`.",
            prompt_line(&format!(
                "{}{separator}{}",
                workspace.trim_end_matches(['/', '\\']),
                folder
            ))
        ));
    }
    let cwd = run_view
        .cwd
        .as_deref()
        .map(str::trim)
        .filter(|cwd| !cwd.is_empty());
    if let Some(cwd) = cwd {
        text.push_str(&format!(
            " This Run starts in the working directory `{}`.",
            prompt_line(cwd)
        ));
    }
    text.push_str(
        " Your commands and file tools run with the machine owner's account permissions, \
         subject to this Computer's execution policy. Prefer the directory the User names; do \
         not scan the whole home directory or an entire drive unless the User asks.",
    );
    // Only the owner's own private Run learns the managed runtime path; the
    // shared-context branch above already returned for another User or a
    // shared Group/Board. The path is a live fact from the machine's latest
    // greeting, so a missing runtime injects nothing rather than promising
    // tools the machine does not have.
    if let Some(python) = links.and_then(|links| links.local_office_python(home)) {
        text.push_str(&format!(
            " Managed office Python (docx, pptx, openpyxl, pandas, pypdf, reportlab, PIL, matplotlib) \
             is ready at `{}`; `NEHA_OFFICE_PYTHON` names that interpreter (PowerShell: `& $env:NEHA_OFFICE_PYTHON`), \
             and `uv` is on PATH.",
            prompt_line(&python)
        ));
    }
    Some(text)
}

/// The one-sentence guide to the fixed toolchain a Worker-shaped Hosted
/// Computer image provides.
///
/// It states only facts the Worker image owns (`deploy/space.Dockerfile`): the
/// read-only root filesystem and preinstalled office libraries and converters.
/// It never mentions live availability or the owner's directories, and stays
/// out of every other Computer kind.
pub(super) fn hosted_computer_prompt(
    computer: &ComputerView,
    links: Option<&dyn BotLinksPort>,
) -> Option<String> {
    if computer.kind != "hosted" || !links.is_some_and(|links| links.hosted_workers()) {
        return None;
    }
    Some(
        "\n\nHosted Worker: read-only root, no sudo/apt; preinstalled python3 (`NEHA_OFFICE_PYTHON`: docx, pptx, openpyxl, pandas, pypdf, reportlab, PIL, matplotlib, WenQuanYi Zen Hei TTF), uv, node/pnpm, ffmpeg, pandoc, soffice, pdftotext/pdftoppm."
            .to_owned(),
    )
}

/// The one-sentence boundary note a main Run on any Hosted Computer reads so
/// the Bot never confuses its isolated cloud workspace with the User's own
/// laptop or desktop, and knows how to guide adding a Local Computer when the
/// User asks to work on local files, repos, or desktop software.
pub(super) fn hosted_computer_scope_prompt(
    computer: &ComputerView,
    manages_space: bool,
) -> Option<&'static str> {
    if computer.kind != "hosted" {
        return None;
    }
    Some(if manages_space {
        "\n\nHosted Computer: you run in an isolated cloud workspace, not on the User's own machine. If they need local files or desktop apps and no Local Computer is available, explain this, then load `present_action` from the `neha` group via `load_tools` and call it with target {\"kind\":\"settings\",\"section\":\"computers\",\"add\":true}."
    } else {
        "\n\nHosted Computer: you run in an isolated cloud workspace, not on the User's own machine. If they need local files or desktop apps, explain this and direct them to Settings → Computers (or their Primary Bot)."
    })
}

/// The extra guidance a main Run reads while its Hosted Computer cannot work.
///
/// `Available` returns the empty string, so a normal Run's prompt stays
/// byte-identical and its prefix cache is untouched. The guidance only names
/// capabilities the Run already has; it never promises a Computer action and
/// never reaches a Subagent, which does not answer the User.
pub(super) fn hosted_computer_availability_prompt(
    availability: HostedComputerAvailability,
) -> &'static str {
    match availability {
        HostedComputerAvailability::Available => "",
        HostedComputerAvailability::Queued => {
            "\n\nYour Hosted Computer is currently waiting in the capacity queue and will come online in the background. Continue the conversation naturally using direct replies, memory, web search, Canvas, Pages, or Space MCP without calling Computer tools unless the User explicitly asks to wait for the Computer now."
        }
        HostedComputerAvailability::Busy => {
            "\n\nIf a Computer tool fails because the Hosted Computer is temporarily busy, tell the User plainly and still deliver whatever you can without the Computer (text, outline, web search, or a Page) instead of stopping at a bare error."
        }
    }
}

/// Whether the Run works on a Computer more than one Bot uses: a Shared Hosted
/// Computer, or a Local Computer that is more than one Bot's Home or Grant.
#[cfg(test)]
pub(super) fn shares_computer(state: &State, run: Id) -> bool {
    shares_computer_for_run_view(state, state.runs.get(&run))
}

/// Whether a caller-resolved Run works on a Computer more than one Bot uses.
pub(super) fn shares_computer_for_run_view(state: &State, run_view: Option<&RunView>) -> bool {
    let Some(run_view) = run_view else {
        return false;
    };
    let Some(bot_view) = state.bots.get(&run_view.bot) else {
        return false;
    };
    let computer_id = crate::computer_access::home_computer(run_view, bot_view);
    let Some(computer) = state.computers.get(&computer_id) else {
        return false;
    };
    match computer.kind.as_str() {
        "hosted" => computer.sharing == ComputerSharing::Shared,
        "local" => {
            // Another User's Local Run hides the owner's directories, so it
            // gets no shared-directory guidance either.
            if run_view.acting != computer.owner {
                return false;
            }
            let mut holders: std::collections::BTreeSet<Id> = state
                .bots
                .values()
                .filter(|bot| bot.computer == computer_id)
                .map(|bot| bot.id)
                .collect();
            holders.extend(
                state
                    .computer_grants_iter()
                    .filter(|(granted, _)| *granted == computer_id)
                    .map(|(_, bot)| *bot),
            );
            holders.len() >= 2
        }
        _ => false,
    }
}
