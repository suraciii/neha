import { createEffect, createSignal, createUniqueId, For, Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type {
  Approval,
  ApprovalScope,
  BotPicture,
  Caution,
  Computer,
  OutgoingDraftValues,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import {
  approvalIntent,
  cautionsOf,
  isHighRiskApproval,
  isLongSummary,
  isWaitingApproval,
  localScope,
  readApprovalExpandDetails,
  rememberApprovalExpandDetails,
} from "@/shared/lib/chat";
import { computerDisplayName, computerKind, computerNameOf } from "@/shared/lib/computers";
import { escapeControls } from "@/shared/lib/format";
import { actionSummary, toolDisplayName } from "@/shared/lib/tools";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import OutgoingDraftCard from "./OutgoingDraftCard";
import "./ApprovalCard.css";

function isVaultFillApproval(approval: Approval): boolean {
  if (approval.tool === "app_type_secret") return true;
  if (approval.tool !== "screen_act" && approval.tool !== "app_act") return false;
  const actions = approval.arguments?.actions;
  if (!Array.isArray(actions)) return false;
  return actions.some(
    (action) =>
      typeof action === "object" &&
      action !== null &&
      (action as Record<string, unknown>).kind === "type_secret",
  );
}

interface ApprovalCardProps {
  approval: Approval;
  botName: string;
  botPicture?: BotPicture | null;
  // The answer for this approval is on its way to the Space.
  pending: boolean;
  // The cards the Chat still waits on, and where this one stands among them.
  // The stream shows one at a time, so the card names the place and the way to
  // the others.
  stack?: { approval: string }[];
  position?: number;
  onDecide: (
    approval: Approval,
    allow: boolean,
    lasting: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ) => void;
  // Whether the reader may make a lasting answer. A folder grant on a local
  // Computer widens the Bot's machine access for every later run, so only the
  // Bot's owner makes one; a User the Bot is shared with still allows the
  // action once.
  canLasting?: boolean;
  // A Group decision covers one action; a lasting rule belongs to a Chat.
  group?: boolean;
  // The card asks the owner of the target Computer to allow that owner's own
  // Bots there. That first-use answer sets the machine's policy even in a
  // shared container; every other shared-container card stays one-time.
  machineOwnerFirstUse?: boolean;
  // The reader moves to another waiting card, by its place in the stack.
  onNavigate?: (position: number) => void;
  // The reader allows every card that waits.
  onAllowAll?: () => void;
  // A Group answers one Action at a time and offers no bulk-answer control.
  allowAllOffered?: boolean;
  // A retained Chat whose Bot is no longer available shows details only.
  readOnly?: boolean;
  // Opens Settings → Approvals without answering or disturbing the waiting
  // Run. A card without a settings entrance keeps its older shape.
  onOpenApprovalsSettings?: () => void;
  // The Computers the Chat knows, so the card names the machine the action
  // would run on and whether it is Local, Hosted, or SSH. A caller with only
  // names still labels the machine; with neither, the card keeps its older
  // shape.
  computers?: Computer[];
  computerNames?: Record<string, string>;
  // The Bot's Home Computer. A card on Home keeps its original wording, because
  // the Chat already names it — unless Home is an SSH Computer, whose machine a
  // reader cannot otherwise see.
  homeComputer?: string | null;
  // The Home Computer's record, when the page has it: a shared Bot's owner may
  // not be the reader, and the Chat's Computer list omits a Computer the reader
  // does not own, so the card would otherwise know no kind for its own machine.
  computer?: Computer | null;
  // Whether this Space can accept edited outgoing draft values. An older Space
  // keeps the draft read-only and only sends it as written.
  draftEditable?: boolean;
}

// The built-in tools whose action runs a command on the Computer.
const COMMAND_TOOLS = new Set(["shell", "run_skill_script"]);

// The built-in tools whose action reaches a file.
const FILE_TOOLS = new Set(["read_file", "write_file", "list_files"]);

// The built-in tools that can be proven read-only for a first-use Local card:
// reading a file or listing/reading with the shell. A shell command the Space
// proved read-only carries no `not_undoable` caution; an older Space that
// sends no cautions list cannot prove a shell command read-only, so only the
// file tools stay gentle without one. Write and execute tools keep the risk
// disclosure.
const READ_ONLY_FIRST_USE_TOOLS = new Set(["list_files", "read_file", "shell"]);

// The three cautions the card can show, each with the sentence the reader
// reads beside it. The record owns the vocabulary; the card owns the words.
const CAUTIONS: Record<Caution, MessageKey> = {
  not_undoable: "approval.caution.notUndoable",
  changes_security: "approval.caution.changesSecurity",
  shares_data: "approval.caution.sharesData",
};

function isReadOnlyFirstUse(approval: Approval): boolean {
  if (
    approval.reason !== "first_use_local" ||
    approval.server ||
    !READ_ONLY_FIRST_USE_TOOLS.has(approval.tool)
  ) {
    return false;
  }
  // A shell command is read-only only when the Space sent the cautions list
  // and omitted `not_undoable`; an old Space without the list falls back to
  // the full risk sentence.
  if (approval.tool === "shell" && !Array.isArray(approval.cautions)) return false;
  return !cautionsOf(approval).includes("not_undoable");
}

// The sentence the card opens with. It is about the Bot and what it asks to
// do. A tool a server owns is named by the server's identity, whatever the
// tool is called; the built-in tools are judged by their own names.
function headlineOf(approval: Approval, namedTarget: boolean): MessageKey {
  if (approval.server) return "approval.headline.callTool";
  if (approval.reason === "first_app_control") return "approval.headline.controlApps";
  // The first use of a Local Computer names everything the Bot may touch there,
  // whatever tool the first action happens to be.
  if (approval.reason === "first_use_local") {
    return namedTarget ? "approval.headline.firstUseLocalNamed" : "approval.headline.firstUseLocal";
  }
  if (approval.reason === "read_grant") return "approval.headline.readFiles";
  if (COMMAND_TOOLS.has(approval.tool)) {
    return "approval.headline.runCommand";
  }
  if (FILE_TOOLS.has(approval.tool)) return "approval.headline.accessFiles";
  return "approval.headline.doThis";
}

// The phrase an Always allow covers, worded for the reader. The Space names the
// range as data, so the words around the command, path, or server name are the
// reader's language; the value itself keeps the Space's spelling.
function scopeText(scope: ApprovalScope | string): string {
  // A pre-upgrade Space sends the old sentence as a bare string; a record the
  // Space upgraded keeps a sentence it could not read as `legacy`. Both are
  // shown as the Space wrote them, never guessed at.
  if (typeof scope === "string") return escapeControls(scope);
  if ("legacy" in scope) return escapeControls(scope.legacy);
  if ("root" in scope) return t("approval.scope.root");
  if ("shell" in scope)
    return t("approval.scope.shell", { prefix: escapeControls(scope.shell.prefix) });
  if ("files" in scope)
    return t("approval.scope.files", { path: escapeControls(scope.files.path) });
  if ("tool" in scope) {
    return t("approval.scope.tool", { tool: toolDisplayName(scope.tool.tool) });
  }
  if ("script" in scope)
    return t("approval.scope.script", {
      script: escapeControls(scope.script.script),
      skill: escapeControls(scope.script.skill),
    });
  if ("server" in scope)
    return t("approval.scope.server", { server: escapeControls(scope.server.server) });
  if ("screen" in scope) return t("approval.scope.screen");
  if ("app_control" in scope) return t("approval.scope.appControl");
  if ("local_computer" in scope) return t("approval.scope.localComputer");
  if ("computer_update" in scope) return t("approval.scope.computerUpdate");
  if ("read_grant" in scope)
    return t("approval.scope.readGrant", { folder: escapeControls(scope.read_grant.folder) });
  return t("approval.scope.grant", { folder: escapeControls(scope.grant.folder) });
}

function isComputerUpdateScope(scope: unknown): boolean {
  return typeof scope === "object" && scope !== null && "computer_update" in scope;
}

// Whether the card still takes an answer: it waits, and its offer has not
// ended.
function isAnswerable(approval: Approval): boolean {
  return approval.expired !== true && isWaitingApproval(approval);
}

// One action a Bot waits to run until the User answers.
export default function ApprovalCard(props: ApprovalCardProps) {
  const summaryId = createUniqueId();
  // A long summary starts open; high-risk cards keep the full command visible
  // by default, and a reader can still fold the long detail explicitly.
  const [longOpen, setLongOpen] = createSignal(true);
  // The remembered browser preference for low-risk cards. A high-risk card
  // ignores it and always shows its real command.
  const [detailsOpen, setDetailsOpen] = createSignal(readApprovalExpandDetails());

  // The stream shows one waiting card at a time, in the same component: a
  // reader who folded the previous card's long summary does not find the
  // next card's summary folded, and a new card reads the current preference.
  createEffect(
    () => props.approval.approval,
    (id, previous) => {
      if (previous !== undefined && previous !== id) {
        setLongOpen(true);
        setDetailsOpen(readApprovalExpandDetails());
      }
    },
  );

  // The Bot's own phrase when the Space recorded a trustworthy model intent
  // in the card's arguments. A raw command, path, or kind chain is never
  // shown as intent.
  const intent = () => approvalIntent(props.approval);
  // A card with cautions, a cross-boundary reason, an outgoing draft, or no
  // trustworthy intent must show the real command regardless of preference.
  const highRisk = () => isHighRiskApproval(props.approval, intent());
  // Whether the real command is visible on this card.
  const commandOpen = () => highRisk() || detailsOpen();
  const toggleCommand = () => {
    if (highRisk()) return;
    const next = !detailsOpen();
    setDetailsOpen(next);
    rememberApprovalExpandDetails(next);
  };

  // A built-in tool is named in the reader's language through the one catalog;
  // the tool names an MCP server chose are external text, so the card shows
  // their control and bidi characters as escapes and the heading wraps them.
  const tool = () => toolDisplayName(props.approval.tool, Boolean(props.approval.server));

  // The machine a first-use card asks about. A copy's first-use answer can
  // name the Local source through its lasting range while its action runs on
  // the Hosted destination, so the card names the machine it consents to.
  const namedComputerId = () => {
    const scope = props.approval.lasting_scope;
    if (
      props.approval.reason === "first_use_local" &&
      scope &&
      typeof scope === "object" &&
      "local_computer" in scope
    ) {
      return scope.local_computer.computer;
    }
    return props.approval.computer;
  };
  // The machine this action would run on, when the record names one: the
  // approval carries its id, and the Chat's Computers say its name and kind.
  const targetComputer = () => {
    const id = namedComputerId();
    const listed = props.computers?.find((computer) => computer.id === id);
    if (listed) return listed;
    const home = props.computer;
    return home && home.id === id ? home : null;
  };
  const targetName = () => {
    const computer = namedComputerId();
    if (!computer) return null;
    // The Home record names its own machine when the Chat's list omits it: a
    // Bot shared with a reader does not list a Computer that reader cannot see.
    // It still goes through the one naming rule so a factory default or empty
    // record name reads in the reader's language.
    const known = targetComputer();
    if (known) {
      // An unnamed record has no readable machine name to weave into the
      // first-use sentence; the card keeps its nameless wording instead of
      // printing the generic "Computer" placeholder.
      if (known.name.trim() === "") {
        return firstUse() ? null : computerNameOf(computer, props.computers, props.computerNames);
      }
      const name = computerDisplayName(
        known,
        props.computers?.length ? props.computers : [known],
      ).trim();
      return name || null;
    }
    const named = props.computerNames?.[computer]?.trim();
    if (named) return named;
    // A first-use headline, reason, and button weave the machine into a
    // sentence. An unknown identifier is not a readable name, so that card
    // falls back to its nameless wording rather than exposing the raw id.
    if (firstUse()) return null;
    return computerNameOf(computer, props.computers, props.computerNames);
  };
  const targetKind = () => {
    const known = targetComputer();
    if (!known) return null;
    return computerKind(known);
  };
  // The machine's kind, not its word: whether the card must name its Home
  // machine turns on what that machine is.
  const targetIsSsh = () => targetComputer()?.kind === "ssh";

  // The Cross-Computer Pivot guard: a Run that read outside its local machine
  // now asks to act on it. The card says so plainly and takes one answer.
  const pivot = () => props.approval.reason === "cross_computer_pivot";
  // The reviewer's sentence exists only when Auto review actually raised the
  // card. An empty value is a boundary card that never reached the reviewer.
  const reviewReason = () => {
    const said = props.approval.review_reason;
    return typeof said === "string" && said.trim() !== "" ? said : null;
  };

  // The question the card asks. It names the Bot and what it wants to do.
  const headline = () =>
    t(headlineOf(props.approval, targetName() !== null), {
      name: props.botName,
      tool: tool(),
      computer: targetName() ?? "",
    });

  // Whether the action belongs to an MCP server rather than a built-in tool.
  const server = () => Boolean(props.approval.server);
  // The first use of a Local Computer has one compact confirmation with three
  // shapes: the machine owner's own Chat allows that Bot first and every Bot
  // of theirs second, a shared container keeps the one-time answer first and
  // that lasting answer second, and a card offering no lasting answer only
  // allows once.
  const firstUse = () => props.approval.reason === "first_use_local";
  // The first use of a Local Computer stays a first-use card under the same
  // consent gate; only its sentence turns gentle when the Space proved the
  // action read-only by omitting the `not_undoable` caution (for a shell
  // command, only when the Space actually sent the cautions list).
  const readOnlyFirstUse = () => isReadOnlyFirstUse(props.approval);

  // The action's summary, in the Space's own words and with its own bound: a
  // summary over 4096 bytes says how many bytes it left out, and that sentence
  // must reach the reader rather than a raw argument the Space did not send.
  // When `cwd` is shown separately on `.approval__cwd`, strip the duplicate
  // trailing ` (in <cwd>)` suffix from the summary line.
  const summary = () =>
    actionSummary(props.approval.tool, props.approval.summary, server(), {
      cwd: props.approval.cwd || null,
      stripCwd: true,
    });
  const long = () => isLongSummary(props.approval.summary);
  // A long summary is clipped only after an explicit fold on a high-risk
  // card; the default state always shows the full command.
  const folded = () => long() && highRisk() && !longOpen();
  const collapsed = () => !commandOpen();

  // The directory the run works in, when the list named one: the action lands
  // there, so the card names it next to the action it belongs to. The Space
  // spells the directory it normalized, and a last name that ends in a space
  // is its own directory, so the card shows the recorded spelling exactly.
  const cwd = () => props.approval.cwd || null;

  // Why the Bot asks. The first use of the User's own Computer comes first,
  // whatever else is true; an ambiguous action has no rule behind it, so it
  // cannot claim one. A Cross-Computer Pivot has its own plain explanation.
  const reason = () => {
    const approval = props.approval;
    if (approval.reason === "cross_computer_pivot") {
      const computer = targetName();
      return computer
        ? t("chatActions.approval.reason.crossComputerPivot", { computer })
        : t("chatActions.approval.reason.crossComputerPivot.generic");
    }
    if (approval.reason === "ssh_action") return t("chat.approval.reason.sshAction");
    const computer = targetName();
    return firstUse()
      ? readOnlyFirstUse()
        ? computer !== null
          ? lastingOffered()
            ? t("chat.approval.reason.firstUseReadOnlyNamed", {
                name: props.botName,
                computer,
              })
            : t("chat.approval.reason.firstUseReadOnlyOnceNamed", {
                name: props.botName,
                computer,
              })
          : lastingOffered()
            ? t("chat.approval.reason.firstUseReadOnly", { name: props.botName })
            : t("chat.approval.reason.firstUseReadOnlyOnce", { name: props.botName })
        : computer !== null
          ? lastingOffered()
            ? t("chat.approval.reason.firstUseNamed", { name: props.botName, computer })
            : t("chat.approval.reason.firstUseOnceNamed", { name: props.botName, computer })
          : lastingOffered()
            ? t("chat.approval.reason.firstUse", { name: props.botName })
            : t("chat.approval.reason.firstUseOnce", { name: props.botName })
      : approval.reason === "first_screen_use"
        ? t("chat.approval.reason.firstScreen", { name: props.botName })
        : approval.reason === "first_app_control"
          ? t("chat.approval.reason.firstAppControl")
          : approval.reason === "first_script_run"
            ? t("chat.approval.reason.firstScript")
            : approval.reason === "first_mcp_call"
              ? t("chat.approval.reason.firstMcp")
              : approval.reason === "grant"
                ? t("chat.approval.reason.grant")
                : approval.reason === "read_grant"
                  ? t("chat.approval.reason.readGrant")
                  : approval.reason === "space_management"
                    ? t("chat.approval.reason.spaceManagement")
                    : approval.reason === "review"
                      ? isVaultFillApproval(approval)
                        ? t("chat.approval.reason.vaultFill")
                        : reviewReason() !== null
                          ? t("chat.approval.reason.reviewHeading")
                          : t("chat.approval.reason.reviewBoundary")
                      : approval.ambiguous
                        ? t("chat.approval.reason.ambiguous")
                        : t("chat.approval.reason.rule");
  };

  // What an Always allow would cover. A null scope is the Space saying that
  // no lasting rule can come from this action; a missing one is a Space that
  // does not say, which leaves this page to name what it can see.
  const scope = () => {
    const approval = props.approval;
    // An explicit `lasting_scope_display`, including an explicit null, is the
    // Space's own answer and never falls back to the raw scope or a local
    // derivation. Only a record that omits the display field falls back to
    // `lasting_scope`, and only when both are absent does this page derive
    // what it can see.
    const shownScope =
      approval.lasting_scope_display !== undefined
        ? approval.lasting_scope_display
        : approval.lasting_scope;
    if (
      (approval.reason !== "rule" &&
        approval.reason !== "grant" &&
        approval.reason !== "read_grant" &&
        approval.reason !== "first_use_local" &&
        approval.reason !== "first_script_run" &&
        approval.reason !== "first_mcp_call" &&
        approval.reason !== "first_screen_use" &&
        approval.reason !== "first_app_control" &&
        approval.reason !== "ssh_action" &&
        approval.reason !== "space_management") ||
      shownScope === null
    )
      return null;
    if (shownScope !== undefined) {
      // An empty sentence is a pre-upgrade record spelling "no lasting rule",
      // and an empty range would offer an answer that covers nothing.
      if (typeof shownScope === "string") {
        return shownScope === "" ? null : t("approval.scope", { scope: scopeText(shownScope) });
      }
      if ("legacy" in shownScope && shownScope.legacy === "") return null;
      return t("approval.scope", { scope: scopeText(shownScope) });
    }
    // The first use of a Local Computer has no derived range: an old record
    // without a stated scope still offers no lasting answer.
    if (approval.reason === "first_use_local") return null;
    const local = localScope(approval);
    return local ? t("approval.scope", { scope: t(local.key, local.params) }) : null;
  };

  // Whether the card's machine is the Chat's own Home Computer.
  const onHome = () =>
    Boolean(props.homeComputer) && props.approval.computer === props.homeComputer;

  // Where the action would run, at the top of the card: its machine and kind,
  // or just its name when the page has names alone.
  const targetLine = () => {
    const name = targetName();
    if (name === null) return null;
    // The first-use headline names the machine itself, so the badge would
    // only repeat it.
    if (firstUse()) return null;
    // Home keeps its older wording unless it is an SSH Computer: that machine
    // is somewhere else entirely, and the card is the only place naming it.
    if (onHome() && !targetIsSsh()) return null;
    const kind = targetKind();
    return kind === null
      ? t("chatActions.approval.computerName", { computer: name })
      : t("chatActions.approval.computer", { computer: name, kind });
  };

  // Whether the card offers a lasting answer. A folder grant on a Local
  // Computer widens the owner's machine access for later runs, so only the
  // owner makes one; a User the Bot is shared with allows the action once. A
  // Cross-Computer Pivot never offers one, because the Run would carry the
  // taint of what it read into a lasting rule.
  const lastingOffered = () =>
    !pivot() &&
    (!props.group || props.machineOwnerFirstUse === true) &&
    !props.readOnly &&
    props.approval.path_style !== undefined &&
    props.approval.path_style !== null &&
    scope() !== null &&
    ((props.approval.reason !== "grant" && props.approval.reason !== "read_grant") ||
      props.canLasting !== false);
  const computerUpdate = () =>
    props.approval.tool === "space_update_computer" ||
    isComputerUpdateScope(props.approval.lasting_scope);

  // The lasting answer names the machine it covers, so a reader never takes it
  // for one that reaches another Computer. The first-use card words its own
  // lasting choice below, so this covers the other reasons.
  const lastingLabel = () => {
    if (computerUpdate()) return t("chat.approval.alwaysAllowComputerUpdate");
    const name = onHome() && !targetIsSsh() ? null : targetName();
    if (props.approval.reason === "read_grant") {
      return name === null
        ? t("chat.approval.alwaysAllowRead")
        : t("chatActions.approval.alwaysAllowReadOn", { computer: name });
    }
    return name === null
      ? t("chat.approval.alwaysAllow")
      : t("chatActions.approval.alwaysAllowOn", { computer: name });
  };

  // The sentence an Always allow covers, shown only when the card offers one.
  // The first-use and Computer-update cards hide the general range: their
  // buttons already say what lasts, and only a shared container keeps one
  // clarifying line for first-use.
  const offeredScope = () => {
    if (firstUse()) {
      if (props.group !== true || !lastingOffered()) return null;
      const computer = targetName();
      return computer === null
        ? t("chat.approval.firstUse.sharedScope")
        : t("chat.approval.firstUse.sharedScopeNamed", { computer });
    }
    if (computerUpdate()) return null;
    return lastingOffered() ? scope() : null;
  };

  // What the answer was. The card shows the outcome in place of its actions.
  const outcome = () => {
    if (props.approval.expired) return t("approval.outcome.expired");
    if (props.approval.decided === true) {
      if (firstUse()) {
        const computer = targetName();
        if (props.approval.decidedLasting === true) {
          return computer === null
            ? t("approval.outcome.firstUseAllBots")
            : t("approval.outcome.firstUseAllBotsNamed", { computer });
        }
        if (props.approval.decidedLasting === false) {
          if (!props.group && (lastingOffered() || scope() !== null)) {
            return computer === null
              ? t("approval.outcome.firstUseThisBot", { name: props.botName })
              : t("approval.outcome.firstUseThisBotNamed", { name: props.botName, computer });
          }
          return t("approval.outcome.firstUseOnce");
        }
      }
      if (computerUpdate()) {
        return props.approval.decidedLasting === true
          ? t("approval.outcome.computerUpdateAuto")
          : t("approval.outcome.computerUpdateOnce");
      }
      return t("approval.outcome.allowed");
    }
    if (props.approval.decided === false) return t("approval.outcome.denied");
    return null;
  };

  // The first-use primary answer always sends lasting=false. In the owner's
  // own Chat that records the Bot-level first use, so the button names that
  // Bot; a shared container or a card with no lasting answer covers only this
  // once. The lasting answer covering every Bot of the owner's is secondary.
  const firstUsePrimaryLabel = () =>
    !props.group && lastingOffered()
      ? t("chat.approval.onlyThisBot", { name: props.botName })
      : t("chat.approval.firstUseAllowOnce");

  // The owner-wide answer names the machine when the card knows it.
  const allowAllBotsLabel = () => {
    const computer = targetName();
    return computer === null
      ? t("chat.approval.allowAllBots")
      : t("chat.approval.allowAllBotsOn", { computer });
  };

  // What the outcome's mark says: a check for an allow, an x for a deny, and a
  // clock for an offer that ended. The word beside it carries the meaning.
  const outcomeMark = () => {
    if (props.approval.expired) return "clock";
    if (props.approval.decided === false) return "x";
    if (props.approval.decided === true) return "check";
    return "clock";
  };

  // Where the card stands among the cards that wait. The stream shows one at a
  // time, so a stack of more than one names the place and the way to the rest.
  const total = () => props.stack?.length ?? 0;
  const place = () => (props.position ?? 0) + 1;
  const stacked = () => total() > 1 && outcome() === null;

  return (
    <Show
      when={props.approval.outgoing_draft}
      fallback={
        <article
          class="approval"
          aria-live="polite"
          data-approval={props.approval.approval}
          tabindex={-1}
        >
          <header class="approval__head">
            <BotAvatar
              name={props.botName}
              picture={props.botPicture}
              state={outcome() === null ? "waiting" : "idle"}
              showDot={false}
              size="sm"
            />
            <div class="approval__head-text">
              <h2>{headline()}</h2>
              <Show when={targetLine()}>
                {(line) => <p class="approval__computer">{line()}</p>}
              </Show>
              <Show when={server()}>
                <p class="approval__source">{t("approval.server")}</p>
              </Show>
              <Show when={props.approval.subagent_title}>
                {(title) => (
                  <p class="approval__source">
                    {t("approval.subagent", { title: escapeControls(title()) })}
                  </p>
                )}
              </Show>
            </div>
          </header>

          {/* The Bot's own phrase for the action, marked as the Bot's words
          so it stays distinct from the system facts around it. */}
          <Show when={intent()}>
            {(note) => (
              <p class="approval__intent">
                <span class="approval__intent-label">{t("approval.botNote")}</span>
                <span class="approval__intent-text">{note()}</span>
              </p>
            )}
          </Show>

          {/* The action's identity: its tool, the summary the Space bounded, and
          the directory it lands in. The tool stays visible, because a server
          may name a tool after a built-in one and the summary may repeat its
          tool's name. */}
          <div class="approval__action">
            <p class={`approval__tool${server() ? " mono" : ""}`}>{tool()}</p>
            <pre
              id={summaryId}
              class={`approval__summary${collapsed() ? " approval__summary--collapsed" : ""}${folded() ? " approval__summary--folded" : ""}`}
            >
              {summary()}
            </pre>
            <Show when={long() && highRisk()}>
              <Button
                variant="link"
                class="approval__expand"
                ariaExpanded={longOpen()}
                onClick={() => setLongOpen(!longOpen())}
              >
                {longOpen() ? t("approval.showLess") : t("approval.showFull")}
              </Button>
            </Show>
            <Show when={!highRisk()}>
              <Button
                variant="link"
                class="approval__toggle"
                ariaExpanded={commandOpen()}
                ariaControls={summaryId}
                iconEnd={commandOpen() ? "chevron-up" : "chevron-down"}
                onClick={toggleCommand}
              >
                {commandOpen() ? t("approval.showLess") : t("approval.showCommand")}
              </Button>
            </Show>
            <Show when={cwd()}>
              {(path) => <p class="approval__cwd">{t("approval.cwd", { path: path() })}</p>}
            </Show>
          </div>

          <Show when={cautionsOf(props.approval).length > 0}>
            <ul class="approval__cautions">
              <For each={cautionsOf(props.approval)}>
                {(caution) => <li class="approval__caution">{t(CAUTIONS[caution])}</li>}
              </For>
            </ul>
          </Show>

          <p class="approval__reason">{reason()}</p>

          <Show when={reviewReason()}>
            {(reviewed) => (
              <p class="approval__reason">
                {t("chat.approval.reason.review", { reason: escapeControls(reviewed()) })}
              </p>
            )}
          </Show>

          {/* The User chose Auto review but no review Model could answer; the
          card names the switch to human confirmation instead of hiding it. */}
          <Show when={props.approval.review_unavailable === true}>
            <p class="approval__reason approval__unavailable" role="status">
              {t("chat.approval.reviewUnavailable")}
            </p>
          </Show>

          <Show when={offeredScope()}>{(line) => <p class="approval__scope">{line()}</p>}</Show>

          <Show
            when={outcome() === null}
            fallback={
              <p
                class={`approval__outcome ${props.approval.decided === false ? "approval__outcome--denied" : ""} ${props.approval.expired ? "approval__outcome--expired" : ""}`}
                role="status"
              >
                <Icon name={outcomeMark()} size="sm" />
                {outcome()}
              </p>
            }
          >
            <Show
              when={!props.readOnly}
              fallback={
                <p class="approval__reason" role="status">
                  {t("roster.noLongerAvailable")}
                </p>
              }
            >
              <div class="approval__actions">
                <Show
                  when={firstUse()}
                  fallback={
                    <>
                      <Button
                        variant="primary"
                        disabled={props.pending || !isAnswerable(props.approval)}
                        onClick={() => props.onDecide(props.approval, true, false)}
                      >
                        {props.approval.reason === "read_grant"
                          ? t("chat.approval.allowReadOnce")
                          : computerUpdate()
                            ? t("chat.approval.updateComputer")
                            : t("chat.approval.allowOnce")}
                      </Button>
                      <Show when={lastingOffered()}>
                        <Button
                          disabled={props.pending || !isAnswerable(props.approval)}
                          onClick={() => props.onDecide(props.approval, true, true)}
                        >
                          {lastingLabel()}
                        </Button>
                      </Show>
                    </>
                  }
                >
                  <Button
                    variant="primary"
                    disabled={props.pending || !isAnswerable(props.approval)}
                    onClick={() => props.onDecide(props.approval, true, false)}
                  >
                    {firstUsePrimaryLabel()}
                  </Button>
                  <Show when={lastingOffered()}>
                    <Button
                      disabled={props.pending || !isAnswerable(props.approval)}
                      onClick={() => props.onDecide(props.approval, true, true)}
                    >
                      {allowAllBotsLabel()}
                    </Button>
                  </Show>
                </Show>
                <Button
                  variant="danger"
                  disabled={props.pending || !isAnswerable(props.approval)}
                  onClick={() => props.onDecide(props.approval, false, false)}
                >
                  {t("chat.approval.deny")}
                </Button>
              </div>
              <Show when={stacked()}>
                <div class="approval__stack">
                  <span class="approval__stack-place" role="status">
                    {t("approval.stack.position", { position: place(), total: total() })}
                  </span>
                  <Button disabled={place() <= 1} onClick={() => props.onNavigate?.(place() - 2)}>
                    {t("approval.stack.previous")}
                  </Button>
                  <Button disabled={place() >= total()} onClick={() => props.onNavigate?.(place())}>
                    {t("approval.stack.next")}
                  </Button>
                  <Show when={props.allowAllOffered !== false && !pivot()}>
                    <Button
                      // The page answers one card at a time; allowing all while an
                      // answer is on its way would start the run with no card to answer.
                      disabled={props.pending}
                      onClick={() => props.onAllowAll?.()}
                    >
                      {t("approval.stack.allowAll")}
                    </Button>
                  </Show>
                </div>
              </Show>
            </Show>
          </Show>
          <Show when={!props.readOnly && props.onOpenApprovalsSettings}>
            <footer class="approval__foot">
              <Button
                variant="link"
                class="approval__manage"
                onClick={() => props.onOpenApprovalsSettings?.()}
              >
                {t("approval.manageSettings")}
              </Button>
            </footer>
          </Show>
        </article>
      }
    >
      {(draft) => (
        <article
          class="approval approval--draft"
          aria-live="polite"
          data-approval={props.approval.approval}
          tabindex={-1}
        >
          <OutgoingDraftCard
            draft={draft()}
            cardKey={props.approval.approval}
            decided={props.approval.decided}
            decidedValues={props.approval.decided_outgoing_draft}
            expired={props.approval.expired}
            pending={props.pending}
            editable={props.draftEditable !== false}
            showOldServerHint={props.draftEditable === false}
            canAnswer={isAnswerable(props.approval)}
            unavailable={props.readOnly === true}
            botName={props.botName}
            botPicture={props.botPicture}
            subagentTitle={props.approval.subagent_title}
            onSend={(values) =>
              props.onDecide(
                props.approval,
                true,
                false,
                props.draftEditable === false ? undefined : values,
              )
            }
            onDecline={() => props.onDecide(props.approval, false, false)}
          />
          <Show when={total() > 1 && isAnswerable(props.approval) && !props.readOnly}>
            <div class="approval__stack">
              <span class="approval__stack-place" role="status">
                {t("approval.stack.position", { position: place(), total: total() })}
              </span>
              <Button disabled={place() <= 1} onClick={() => props.onNavigate?.(place() - 2)}>
                {t("approval.stack.previous")}
              </Button>
              <Button disabled={place() >= total()} onClick={() => props.onNavigate?.(place())}>
                {t("approval.stack.next")}
              </Button>
            </div>
          </Show>
          <Show when={!props.readOnly && props.onOpenApprovalsSettings}>
            <footer class="approval__foot">
              <Button
                variant="link"
                class="approval__manage"
                onClick={() => props.onOpenApprovalsSettings?.()}
              >
                {t("approval.manageSettings")}
              </Button>
            </footer>
          </Show>
        </article>
      )}
    </Show>
  );
}
