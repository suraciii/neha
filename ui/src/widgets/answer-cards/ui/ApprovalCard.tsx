import {
  createEffect,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type {
  Approval,
  ApprovalScope,
  BotPicture,
  Computer,
  OutgoingDraftValues,
} from "@/shared/api";
import {
  hasActiveDesktopSession,
  type MessageKey,
  permissionKind,
  permissionState,
  t,
} from "@/shared/i18n";
import {
  approvalFactLine,
  approvalIntent,
  cautionsOf,
  clippedText,
  formatApprovalCwd,
  hasReadableApprovalFact,
  httpFillHost,
  isHighRiskApproval,
  isVaultFillApproval,
  isWaitingApproval,
  localScope,
  oneLine,
  rawApprovalDetail,
  readAppAccessIntroSeen,
  readApprovalExpandDetails,
  rememberAppAccessIntroSeen,
  rememberApprovalExpandDetails,
  shouldShowDetailsByDefault,
  splitShellCommandSteps,
  type VisibleApprovalCaution,
  visibleApprovalCautions,
  visibleExternalHosts,
} from "@/shared/lib/chat";
import {
  computerDisplayName,
  computerKind,
  computerNameOf,
  isWindowsComputer,
} from "@/shared/lib/computers";
import { invalidArgumentReason } from "@/shared/lib/errors";
import { cleanWorkTitle, escapeControls } from "@/shared/lib/format";
import { selectElementText } from "@/shared/lib/interaction";
import { toolDisplayName } from "@/shared/lib/tools";
import Button from "@/shared/ui/Button";
import CopyButton from "@/shared/ui/CopyButton";
import type { IconName } from "@/shared/ui/Icon";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import {
  AppApprovalActions,
  AppApprovalBody,
  appApprovalBody,
  appApprovalKind,
} from "./AppApproval";
import ApprovalAttribution, { hasReviewAttribution } from "./ApprovalAttribution";
import OutgoingDraftCard from "./OutgoingDraftCard";
import ThreadSourceLink, { type ApprovalThreadSource } from "./ThreadSourceLink";
import "./ApprovalCard.css";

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
  // The connection is offline: decision controls stay visible but disabled.
  offline?: boolean;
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
  // Reads that same capability at call time, so a change that did not re-render
  // the card still stops a send of local edits.
  draftEditableCheck?: () => boolean;
  initialDraft?: Partial<OutgoingDraftValues>;
  onDraftChange?: (values: OutgoingDraftValues) => void;
  onTakeOver?: () => void;
  // The source Thread a Group main-stream card belongs to. Absent in a
  // one-to-one Chat, inside a Thread, and on a Board, so those draw nothing.
  threadSource?: ApprovalThreadSource;
  // Opens the native permission guide for an approval that needs a system
  // permission. Absent when this surface cannot reach the Computer, so the
  // card disables the guide button and explains why.
  onPermissionGuide?: (
    approval: Approval,
    permission: string,
  ) => Promise<string | null> | undefined;
}

// The built-in tools whose action runs a command on the Computer.
const COMMAND_TOOLS = new Set(["shell", "process_start", "run_skill_script"]);

// The built-in tools whose action reaches a file.
const FILE_TOOLS = new Set(["read_file", "write_file", "edit_file", "list_files"]);

// The built-in tools that can be proven read-only for a first-use Local card:
// reading a file or listing/reading with the shell. A shell command the Space
// proved read-only carries no `not_undoable` caution; an older Space that
// sends no cautions list cannot prove a shell command read-only, so only the
// file tools stay gentle without one. Write and execute tools keep the risk
// disclosure.
const READ_ONLY_FIRST_USE_TOOLS = new Set(["list_files", "read_file", "shell"]);

const VISIBLE_CAUTIONS: Record<VisibleApprovalCaution, MessageKey> = {
  deletes_files: "approval.caution.deletesFiles",
  not_undoable: "approval.caution.irreversible",
  changes_security: "approval.caution.changesSecurity",
  shares_data: "approval.caution.sharesData",
};

const CAUTION_ICONS: Record<VisibleApprovalCaution, IconName> = {
  deletes_files: "trash",
  not_undoable: "lock",
  changes_security: "shield",
  shares_data: "globe",
};

const SHELL_COMMAND_TOOLS = new Set(["shell", "process_start"]);

const PERMISSION_KEYS_ACCESSIBILITY = ["accessibility"] as const;
const PERMISSION_KEYS_WITH_SCREEN_RECORDING = ["accessibility", "screen_recording"] as const;
type PermissionRowKey = (typeof PERMISSION_KEYS_WITH_SCREEN_RECORDING)[number];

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

// The sentence the card opens with when no model-authored intent serves as
// headline. A tool a server owns is named by the server's identity, whatever
// the tool is called; the built-in tools are judged by their own names.
function headlineOf(approval: Approval, namedTarget: boolean, windows = false): MessageKey {
  if (approval.server) return "approval.headline.callTool";
  if (approval.reason === "computer_permission") {
    if (windows) {
      return namedTarget
        ? "approval.permission.windowsLockedTitle"
        : "approval.permission.windowsLockedTitleUnnamed";
    }
    return "approval.permission.title";
  }
  if (approval.reason === "app_access" && approval.app) return "approval.headline.appAccess";
  if (approval.reason === "app_foreground" && approval.app) {
    return "approval.headline.appForeground";
  }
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
  if ("app_grant" in scope) {
    return t("approval.scope.appGrant", { app_name: escapeControls(scope.app_grant.app_name) });
  }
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

function parseCommandStep(step: string): {
  text: string;
  operator: string | null;
  separator: boolean;
} {
  let text = step;
  let operator: string | null = null;
  if (step.endsWith(" &&")) {
    text = step.slice(0, -3);
    operator = " &&";
  } else if (step.endsWith(";")) {
    text = step.slice(0, -1);
    operator = ";";
  }
  return { text, operator, separator: /^echo(?:\s|$)/.test(text.trimStart()) };
}

// One action a Bot waits to run until the User answers.
export default function ApprovalCard(props: ApprovalCardProps) {
  const summaryId = createUniqueId();
  const permissionGuideNoteId = createUniqueId();
  const intent = () => approvalIntent(props.approval);
  const highRisk = () => isHighRiskApproval(props.approval, intent());
  const defaultOpen = () =>
    props.group === true || shouldShowDetailsByDefault(props.approval, intent());

  const [detailsOpen, setDetailsOpen] = createSignal(
    untrack(() => defaultOpen() || readApprovalExpandDetails()),
  );
  // Settled cards stay collapsed to one quiet row until the reader opens Details.
  const [settledOpen, setSettledOpen] = createSignal(false);
  const [copyFailed, setCopyFailed] = createSignal(false);
  const [guideBusy, setGuideBusy] = createSignal(false);
  const [guideFeedback, setGuideFeedback] = createSignal<string | null>(null);
  const [appAccessIntroDismissed, setAppAccessIntroDismissed] = createSignal(false);
  let guideGeneration = 0;
  let commandElement: HTMLElement | undefined;

  onCleanup(() => {
    guideGeneration += 1;
  });

  // The stream shows one waiting card at a time, in the same component: reset
  // local fold state when the displayed approval changes.
  createEffect(
    () => ({ id: props.approval.approval, openByDefault: defaultOpen() }),
    (next, previous) => {
      if (previous !== undefined && previous.id !== next.id) {
        guideGeneration += 1;
        setDetailsOpen(next.openByDefault || readApprovalExpandDetails());
        setSettledOpen(false);
        setCopyFailed(false);
        setGuideBusy(false);
        setGuideFeedback(null);
        setAppAccessIntroDismissed(false);
      }
    },
  );

  const toggleDetails = () => {
    const next = !detailsOpen();
    setDetailsOpen(next);
    setCopyFailed(false);
    if (!defaultOpen()) {
      rememberApprovalExpandDetails(next);
    }
  };

  const onCopyResult = (outcome: "copied" | "failed") => {
    setCopyFailed(outcome === "failed");
    if (outcome === "failed") {
      queueMicrotask(() => selectElementText(commandElement));
    }
  };

  // A built-in tool is named in the reader's language through the one catalog;
  // the tool names an MCP server chose are external text, so the card shows
  // their control and bidi characters as escapes and the heading wraps them.
  const server = () => Boolean(props.approval.server);
  const tool = () => toolDisplayName(props.approval.tool, server());

  const firstUse = () => props.approval.reason === "first_use_local";
  const computerPermission = () => props.approval.reason === "computer_permission";
  const appKind = () => appApprovalKind(props.approval.reason);
  const appAccess = () => appKind() === "access";
  const appForeground = () => appKind() === "foreground";
  const appApproval = () => appKind() !== null;
  const computerUpdate = () =>
    props.approval.tool === "space_update_computer" ||
    isComputerUpdateScope(props.approval.lasting_scope);
  const readOnlyFirstUse = () => isReadOnlyFirstUse(props.approval);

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
    const known = targetComputer();
    if (known) {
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
    if (firstUse()) return null;
    return computerNameOf(computer, props.computers, props.computerNames);
  };
  const targetKind = () => {
    const known = targetComputer();
    if (!known) return null;
    return computerKind(known);
  };
  const targetIsSsh = () => targetComputer()?.kind === "ssh";

  // The live permission rows a system-permission card shows. Only show Screen
  // recording when this action actually requested a screenshot, so an app_act
  // card never shows a red "Not enabled" row alongside "No guide needed".
  const permissionGranted = (kinds: readonly string[]): boolean =>
    (targetComputer()?.permissions ?? []).some(
      (permission) => kinds.includes(permission.kind) && permission.state === "granted",
    );
  const targetIsWindows = () => {
    const known = targetComputer();
    return known !== null && isWindowsComputer(known);
  };
  const targetUsesAtspi = () =>
    (targetComputer()?.permissions ?? []).some((permission) => permission.kind === "atspi");
  const accessibilityGranted = () =>
    permissionGranted(["accessibility", "atspi"]) ||
    (targetIsWindows() && hasActiveDesktopSession(targetComputer()?.permissions));
  const needsScreenRecording = () =>
    props.approval.tool === "app_observe" &&
    props.approval.arguments?.screenshot === true &&
    (targetComputer()?.permissions ?? []).some(
      (permission) => permission.kind === "screen_recording",
    );
  const permissionKeys = (): readonly PermissionRowKey[] =>
    needsScreenRecording() ? PERMISSION_KEYS_WITH_SCREEN_RECORDING : PERMISSION_KEYS_ACCESSIBILITY;
  const permissionRowLabel = (key: PermissionRowKey) =>
    targetIsWindows()
      ? permissionKind(key, true)
      : t(
          key === "screen_recording"
            ? "approval.permission.screenRecording"
            : "approval.permission.accessibility",
        );
  const permissionRowState = (granted: boolean) =>
    targetIsWindows()
      ? permissionState(granted ? "granted" : "denied", true)
      : t(granted ? "approval.permission.granted" : "approval.permission.notGranted");
  const permissionRowGranted = (key: PermissionRowKey) =>
    key === "screen_recording" ? permissionGranted(["screen_recording"]) : accessibilityGranted();
  const requiredPermission = (): string | null => {
    if (!accessibilityGranted()) return "accessibility";
    if (needsScreenRecording() && !permissionGranted(["screen_recording"])) {
      return "screen_recording";
    }
    return null;
  };
  const showPermissionGuideButton = () =>
    !targetIsWindows() && !targetUsesAtspi() && requiredPermission() !== null;
  const permissionTitle = () => {
    if (!targetIsWindows()) return t("approval.permission.title");
    const computer = targetName();
    return computer
      ? t("approval.permission.windowsLockedTitle", { computer })
      : t("approval.permission.windowsLockedTitleUnnamed");
  };
  // A calm inline note when the guide cannot open from this surface.
  const permissionGuideNote = (): string | null => {
    if (props.readOnly || !showPermissionGuideButton()) return null;
    if (!props.onPermissionGuide) return t("approval.permission.guideUnavailable");
    return null;
  };
  // Localize the system-permission guide sentence from structured permission
  // state rather than displaying the server's English fallback sentence verbatim.
  const permissionBody = () => {
    const computer = targetName();
    if (targetIsWindows()) {
      if (requiredPermission() !== null) {
        return computer
          ? t("approval.permission.body.windowsNamed", { computer })
          : t("approval.permission.body.windows");
      }
      return computer
        ? t("approval.permission.body.windowsUnlockedNamed", { computer })
        : t("approval.permission.body.windowsUnlocked");
    }
    const missing = requiredPermission();
    if (missing === null) return t("approval.permission.body.ready");
    if (missing === "screen_recording") {
      return computer
        ? t("approval.permission.body.screenRecordingNamed", { computer })
        : t("approval.permission.body.screenRecording");
    }
    return computer
      ? t("approval.permission.body.accessibilityNamed", { computer })
      : t("approval.permission.body.accessibility");
  };
  const requestPermissionGuide = async () => {
    const approval = props.approval;
    const permission = requiredPermission();
    if (
      permission === null ||
      guideBusy() ||
      props.pending ||
      props.offline === true ||
      !isAnswerable(approval) ||
      !props.onPermissionGuide
    ) {
      return;
    }
    const approvalId = approval.approval;
    const generation = ++guideGeneration;
    setGuideBusy(true);
    setGuideFeedback(null);
    try {
      const message = await props.onPermissionGuide(approval, permission);
      if (generation !== guideGeneration || props.approval.approval !== approvalId) return;
      const trimmed = typeof message === "string" ? message.trim() : "";
      setGuideFeedback(trimmed !== "" ? trimmed : t("computer.permissions.guideOpened"));
    } catch (reason) {
      if (generation !== guideGeneration || props.approval.approval !== approvalId) return;
      setGuideFeedback(invalidArgumentReason(reason) ?? t("computer.permissions.failed"));
    } finally {
      if (generation === guideGeneration && props.approval.approval === approvalId) {
        setGuideBusy(false);
      }
    }
  };

  const pivot = () => props.approval.reason === "cross_computer_pivot";
  const draftEditableNow = () =>
    props.draftEditable !== false && (props.draftEditableCheck?.() ?? true);

  const fallbackHeadline = () =>
    t(headlineOf(props.approval, targetName() !== null, targetIsWindows()), {
      name: props.botName,
      tool: tool(),
      computer: targetName() ?? "",
      app_name: escapeControls(props.approval.app?.app_name ?? ""),
    });

  // On routine low-risk personal cards, promote a clean model-authored intent
  // directly to <h2>. On high-risk, review, or shared-group cards, keep the
  // system-authored <h2> and render the intent underneath as a quiet quote so
  // a prompt-injected Bot can never impersonate Neha's own headline.
  const usesIntentHeadline = () =>
    intent() !== null &&
    !highRisk() &&
    props.approval.reason !== "review" &&
    !hasReviewAttribution(props.approval) &&
    !props.group &&
    !firstUse() &&
    !computerPermission() &&
    !appApproval() &&
    !computerUpdate() &&
    props.approval.reason !== "read_grant" &&
    props.approval.reason !== "grant";

  const headline = () =>
    usesIntentHeadline() ? (intent() ?? fallbackHeadline()) : fallbackHeadline();
  const attributedQuote = () => (usesIntentHeadline() || computerPermission() ? null : intent());

  const appBody = () => appApprovalBody(appKind(), props.approval.app);
  const showAppAccessIntro = () =>
    appAccess() &&
    !props.readOnly &&
    isAnswerable(props.approval) &&
    !appAccessIntroDismissed() &&
    !readAppAccessIntroSeen();
  const decideApp = (allow: boolean, lasting: boolean) => {
    if (props.offline === true || props.pending || props.readOnly) return;
    if (appAccess()) {
      setAppAccessIntroDismissed(true);
      rememberAppAccessIntroSeen();
    }
    props.onDecide(props.approval, allow, lasting);
  };

  const factLine = () => approvalFactLine(props.approval);
  const displayFact = () => factLine() ?? tool();
  const cwd = () => props.approval.cwd || null;
  const shortCwd = () => formatApprovalCwd(cwd());
  const detailText = () => rawApprovalDetail(props.approval, tool());
  const hasDetails = () => !appApproval() && (detailText() !== "" || cwd() !== null);
  const shellCommand = () => !server() && SHELL_COMMAND_TOOLS.has(props.approval.tool);
  const commandSteps = () => {
    const text = detailText();
    if (text === "" || !shellCommand()) return [text];
    return splitShellCommandSteps(text);
  };
  const useSteps = () => !copyFailed() && commandSteps().length > 1;

  const visibleCautions = () => visibleApprovalCautions(props.approval);
  const externalHosts = () => visibleExternalHosts(props.approval);
  const sharesData = () => visibleCautions().includes("shares_data");
  const otherCautions = () => visibleCautions().filter((caution) => caution !== "shares_data");
  const externalHostPrefix = () => t("approval.externalHost", { host: "" }).trim();
  const httpFillWarning = () => {
    const origin = props.approval.http_fill_origin;
    return isVaultFillApproval(props.approval) && origin
      ? t("chat.approval.httpFillWarning", { host: httpFillHost(origin) })
      : null;
  };

  // Why the Bot asks.
  const deterministicReason = () => {
    const approval = props.approval;
    if (appApproval()) return appBody();
    if (approval.reason === "cross_computer_pivot") {
      const computer = targetName();
      return computer
        ? t("chatActions.approval.reason.crossComputerPivot", { computer })
        : t("chatActions.approval.reason.crossComputerPivot.generic");
    }
    if (approval.reason === "ssh_action") return t("chat.approval.reason.sshAction");
    const computer = targetName();
    const sharedOnce = Boolean(props.group);
    // A solo owner's Local first-use card still retires Bot-level consent even
    // when whole-machine `lasting_scope` is omitted (e.g. solo wakes, quiet
    // watchers, owner schedules); reserve "This applies once." for shared
    // conversations and non-owner Local cards.
    const firstUsePersists =
      lastingOffered() || (!sharedOnce && props.machineOwnerFirstUse === true);
    return firstUse()
      ? readOnlyFirstUse()
        ? computer !== null
          ? firstUsePersists
            ? t("chat.approval.reason.firstUseReadOnlyNamed", {
                name: props.botName,
                computer,
              })
            : sharedOnce
              ? t("chat.approval.reason.firstUseReadOnlySharedOnceNamed", {
                  name: props.botName,
                  computer,
                })
              : t("chat.approval.reason.firstUseReadOnlyOnceNamed", {
                  name: props.botName,
                  computer,
                })
          : firstUsePersists
            ? t("chat.approval.reason.firstUseReadOnly", { name: props.botName })
            : sharedOnce
              ? t("chat.approval.reason.firstUseReadOnlySharedOnce", { name: props.botName })
              : t("chat.approval.reason.firstUseReadOnlyOnce", { name: props.botName })
        : computer !== null
          ? firstUsePersists
            ? t("chat.approval.reason.firstUseNamed", { name: props.botName, computer })
            : sharedOnce
              ? t("chat.approval.reason.firstUseSharedOnceNamed", {
                  name: props.botName,
                  computer,
                })
              : t("chat.approval.reason.firstUseOnceNamed", { name: props.botName, computer })
          : firstUsePersists
            ? t("chat.approval.reason.firstUse", { name: props.botName })
            : sharedOnce
              ? t("chat.approval.reason.firstUseSharedOnce", { name: props.botName })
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
                        ? approval.http_fill_origin
                          ? t("chat.approval.reason.vaultFillHttp")
                          : t("chat.approval.reason.vaultFill")
                        : props.group
                          ? t("chat.approval.reason.sharedConversation")
                          : approval.review_context === "process_wake"
                            ? t("chat.approval.reason.processWake")
                            : approval.review_context === "process_wake_external"
                              ? t("chat.approval.reason.processWakeExternal")
                              : approval.review_context === "automation"
                                ? t("chat.approval.reason.automation")
                                : approval.review_context === "automation_external"
                                  ? t("chat.approval.reason.automationExternal")
                                  : approval.review_context === "subagent"
                                    ? t("chat.approval.reason.subagent")
                                    : t("chat.approval.reason.externalContent")
                      : approval.ambiguous
                        ? t("chat.approval.reason.ambiguous")
                        : approval.rule !== null && approval.rule !== undefined
                          ? t("chat.approval.reason.rule")
                          : approval.review_context === "process_wake"
                            ? t("chat.approval.reason.processWake")
                            : approval.review_context === "process_wake_external"
                              ? t("chat.approval.reason.processWakeExternal")
                              : approval.review_context === "automation"
                                ? t("chat.approval.reason.automation")
                                : approval.review_context === "automation_external"
                                  ? t("chat.approval.reason.automationExternal")
                                  : approval.script !== null &&
                                      approval.script !== undefined &&
                                      approval.lasting_scope === null
                                    ? t("chat.approval.reason.scriptAsk")
                                    : targetComputer()?.kind === "local" &&
                                        targetComputer()?.execution_policy === "ask_every"
                                      ? computer !== null
                                        ? t("chat.approval.reason.localAskEveryNamed", {
                                            computer,
                                          })
                                        : t("chat.approval.reason.localAskEvery")
                                      : t("chat.approval.reason.generic");
  };

  // What an Always allow would cover.
  const scope = () => {
    const approval = props.approval;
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
        approval.reason !== "app_access" &&
        approval.reason !== "app_foreground" &&
        approval.reason !== "ssh_action" &&
        approval.reason !== "space_management") ||
      shownScope === null
    )
      return null;
    if (shownScope !== undefined) {
      if (typeof shownScope === "string") {
        return shownScope === "" ? null : t("approval.scope", { scope: scopeText(shownScope) });
      }
      if ("legacy" in shownScope && shownScope.legacy === "") return null;
      return t("approval.scope", { scope: scopeText(shownScope) });
    }
    if (approval.reason === "first_use_local") return null;
    const local = localScope(approval);
    return local ? t("approval.scope", { scope: t(local.key, local.params) }) : null;
  };

  const onHome = () =>
    Boolean(props.homeComputer) && props.approval.computer === props.homeComputer;

  const targetLine = () => {
    if (computerPermission() || appApproval()) return null;
    const name = targetName();
    if (name === null) return null;
    if (firstUse()) return null;
    if (onHome() && !targetIsSsh()) return null;
    const kind = targetKind();
    return kind === null
      ? t("chatActions.approval.computerName", { computer: name })
      : t("chatActions.approval.computer", { computer: name, kind });
  };

  const lastingOffered = () =>
    !pivot() &&
    (!props.group || props.machineOwnerFirstUse === true || appApproval()) &&
    !props.readOnly &&
    (appApproval() ||
      (props.approval.path_style !== undefined && props.approval.path_style !== null)) &&
    scope() !== null &&
    ((props.approval.reason !== "grant" && props.approval.reason !== "read_grant") ||
      props.canLasting !== false);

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

  const outcome = () => {
    if (props.approval.expired) return t("approval.outcome.expired");
    if (props.approval.decided === true) {
      if (computerPermission() && targetIsWindows()) {
        return t("approval.permission.windowsContinued");
      }
      if (appAccess()) {
        return props.approval.decidedLasting === true
          ? t("approval.appAccess.allowed")
          : t("approval.outcome.firstUseOnce");
      }
      if (appForeground()) {
        return props.approval.decidedLasting === true
          ? t("approval.appForeground.allowed", {
              app_name: escapeControls(props.approval.app?.app_name ?? ""),
            })
          : t("approval.outcome.firstUseOnce");
      }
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
    if (props.approval.decided === false) {
      if (computerPermission() && targetIsWindows()) {
        return t("approval.permission.windowsCanceled");
      }
      return t("approval.outcome.denied");
    }
    return null;
  };

  const firstUsePrimaryLabel = () =>
    !props.group && lastingOffered()
      ? t("chat.approval.onlyThisBot", { name: props.botName })
      : t("chat.approval.firstUseAllowOnce");

  const allowAllBotsLabel = () => {
    const computer = targetName();
    return computer === null
      ? t("chat.approval.allowAllBots")
      : t("chat.approval.allowAllBotsOn", { computer });
  };

  const outcomeMark = () => {
    if (props.approval.expired) return "clock";
    if (props.approval.decided === false) return "x";
    if (props.approval.decided === true) return "check";
    return "clock";
  };

  const settledTitle = () =>
    (computerPermission() ? permissionTitle() : null) ??
    (appApproval() ? fallbackHeadline() : null) ??
    intent() ??
    (hasReadableApprovalFact(props.approval) ? factLine() : null) ??
    (!firstUse() && detailText() ? clippedText(oneLine(detailText()), 48) : null) ??
    headline();

  const hasSettledDetails = () =>
    hasDetails() ||
    appBody() !== "" ||
    hasReviewAttribution(props.approval) ||
    cleanWorkTitle(props.approval.subagent_title) !== "" ||
    otherCautions().length > 0 ||
    sharesData() ||
    externalHosts().length > 0 ||
    httpFillWarning() !== null ||
    props.threadSource !== undefined;

  const settingsButton = () => (
    <Show when={!props.readOnly && props.onOpenApprovalsSettings}>
      <IconButton
        icon="gear"
        size="sm"
        class="approval__settings"
        label={t("approval.manageSettings")}
        onClick={() => props.onOpenApprovalsSettings?.()}
      />
    </Show>
  );

  const appActions = () => (
    <Show when={appKind()}>
      {(kind) => (
        <AppApprovalActions
          kind={kind()}
          lasting={lastingOffered()}
          disabled={props.pending || props.offline === true || !isAnswerable(props.approval)}
          onAllow={(lasting) => decideApp(true, lasting)}
          onDeny={() => decideApp(false, false)}
        />
      )}
    </Show>
  );

  const total = () => props.stack?.length ?? 0;
  const place = () => (props.position ?? 0) + 1;
  const stacked = () => total() > 1 && outcome() === null;

  const copyControl = () => (
    <CopyButton
      class="approval__copy"
      size="sm"
      variant="ghost"
      value={detailText()}
      label={t("approval.copyCommand")}
      copiedLabel={t("approval.commandCopied")}
      failedLabel={t("approval.copyFailed")}
      onResult={onCopyResult}
    />
  );

  const commandBody = (allowSteps: boolean) => (
    <Show when={detailText()}>
      {(text) => (
        <Show
          when={allowSteps && useSteps()}
          fallback={
            <pre
              ref={(element) => {
                commandElement = element;
              }}
              class="approval__summary"
            >
              {text()}
            </pre>
          }
        >
          <ol
            ref={(element) => {
              commandElement = element;
            }}
            class="approval__summary approval__steps"
            dir="ltr"
          >
            <For each={commandSteps()}>
              {(step, index) => {
                const parts = () => parseCommandStep(step);
                const command = () => parts().text.match(/^(\S+)([\s\S]*)$/);
                return (
                  <li
                    class={`approval__step${parts().separator ? " approval__step--separator" : ""}`}
                    data-n={String(index() + 1)}
                  >
                    <code>
                      <Show when={command()} fallback={parts().text}>
                        {(match) => (
                          <>
                            <b>{match()[1]}</b>
                            {match()[2]}
                          </>
                        )}
                      </Show>
                      <Show when={parts().operator}>
                        {(operator) => <span class="approval__operator">{operator()}</span>}
                      </Show>
                    </code>
                  </li>
                );
              }}
            </For>
          </ol>
        </Show>
      )}
    </Show>
  );

  const cautionsList = () => (
    <Show
      when={
        otherCautions().length > 0 ||
        sharesData() ||
        externalHosts().length > 0 ||
        httpFillWarning() !== null
      }
    >
      <ul class="approval__cautions">
        <Show when={httpFillWarning()}>
          {(warning) => (
            <li class="approval__caution approval__caution--danger">
              <Icon name="shield" size="sm" />
              <span>{warning()}</span>
            </li>
          )}
        </Show>
        <For each={otherCautions()}>
          {(caution) => (
            <li class="approval__caution approval__caution--danger">
              <Icon name={CAUTION_ICONS[caution]} size="sm" />
              <span>{t(VISIBLE_CAUTIONS[caution])}</span>
            </li>
          )}
        </For>
        <Show when={sharesData() && externalHosts().length > 0}>
          <li class="approval__caution approval__caution--danger approval__caution--host">
            <Icon name="globe" size="sm" />
            <span>
              {t("approval.caution.sharesData")} · {externalHostPrefix()}{" "}
              <For each={externalHosts()}>
                {(host, index) => (
                  <>
                    <Show when={index() > 0}>{", "}</Show>
                    <code>{host}</code>
                  </>
                )}
              </For>
            </span>
          </li>
        </Show>
        <Show when={sharesData() && externalHosts().length === 0}>
          <li class="approval__caution approval__caution--danger">
            <Icon name="globe" size="sm" />
            <span>{t("approval.caution.sharesData")}</span>
          </li>
        </Show>
        <Show when={!sharesData()}>
          <For each={externalHosts()}>
            {(host) => (
              <li class="approval__caution approval__caution--host">
                <span>{t("approval.externalHost", { host })}</span>
              </li>
            )}
          </For>
        </Show>
      </ul>
    </Show>
  );

  const attributionLine = () => (
    <Show
      when={hasReviewAttribution(props.approval)}
      fallback={<p class="approval__reason">{deterministicReason()}</p>}
    >
      <ApprovalAttribution approval={props.approval} />
    </Show>
  );

  const permissionStatusList = () => (
    <ul class="approval__permissions" aria-label={t("approval.permission.status")}>
      <For each={permissionKeys()}>
        {(key) => {
          const granted = () => permissionRowGranted(key);
          return (
            <li class="approval__permission" data-permission={key}>
              <span class="approval__permission-label">{permissionRowLabel(key)}</span>
              <span class="approval__permission-sep">{t("approval.permission.separator")}</span>
              <span
                class={`approval__permission-state${
                  granted() ? " approval__permission-state--granted" : ""
                }`}
              >
                {permissionRowState(granted())}
              </span>
            </li>
          );
        }}
      </For>
    </ul>
  );

  const stackNavigation = () => (
    <Show when={stacked()}>
      <div class="approval__stack">
        <span class="approval__stack-place" role="status">
          {t("approval.stack.position", { position: place(), total: total() })}
        </span>
        <IconButton
          icon="chevron-left"
          size="sm"
          variant="quiet"
          label={t("approval.stack.previous")}
          disabled={place() <= 1}
          onClick={() => props.onNavigate?.(place() - 2)}
        />
        <IconButton
          icon="chevron-right"
          size="sm"
          variant="quiet"
          label={t("approval.stack.next")}
          disabled={place() >= total()}
          onClick={() => props.onNavigate?.(place())}
        />
        <Show
          when={
            props.allowAllOffered !== false &&
            !pivot() &&
            !computerPermission() &&
            !appApproval() &&
            httpFillWarning() === null
          }
        >
          <Button
            variant="quiet"
            size="sm"
            class="approval__stack-allow"
            disabled={props.pending || props.offline === true}
            onClick={() => props.onAllowAll?.()}
          >
            {t("approval.stack.allowAll")}
          </Button>
        </Show>
      </div>
    </Show>
  );

  return (
    <Show
      when={props.approval.outgoing_draft}
      fallback={
        <Show
          when={outcome() === null}
          fallback={
            <article
              class="approval approval--settled"
              aria-live="polite"
              data-approval={props.approval.approval}
              data-wait-card={props.approval.approval}
              tabindex={-1}
            >
              <div class="approval__settled-row">
                <div class="approval__settled-summary">
                  <span
                    class={`approval__outcome ${props.approval.decided === false ? "approval__outcome--denied" : ""} ${props.approval.expired ? "approval__outcome--expired" : ""}`}
                    role="status"
                  >
                    <Icon name={outcomeMark()} size="sm" />
                    {outcome()}
                  </span>
                  <span class="approval__settled-sep" aria-hidden="true">
                    ·
                  </span>
                  <span class="approval__settled-title">{settledTitle()}</span>
                </div>
                <Show when={hasSettledDetails()}>
                  <Button
                    variant="link"
                    size="sm"
                    class="approval__toggle"
                    ariaExpanded={settledOpen()}
                    ariaControls={summaryId}
                    iconEnd={settledOpen() ? "chevron-up" : "chevron-down"}
                    onClick={() => {
                      setSettledOpen(!settledOpen());
                      setCopyFailed(false);
                    }}
                  >
                    {settledOpen() ? t("approval.showLess") : t("approval.details")}
                  </Button>
                </Show>
              </div>
              <Show when={settledOpen() && hasSettledDetails()}>
                <div id={summaryId} class="approval__settled-details">
                  <Show when={props.threadSource}>
                    {(source) => <ThreadSourceLink source={source()} />}
                  </Show>
                  <Show
                    when={!computerPermission() && !appApproval()}
                    fallback={
                      <>
                        <Show
                          when={appApproval()}
                          fallback={
                            <>
                              <p class="approval__permission-body">{permissionBody()}</p>
                              {permissionStatusList()}
                            </>
                          }
                        >
                          <Show when={appBody()}>
                            {(body) => <p class="approval__app-body">{body()}</p>}
                          </Show>
                        </Show>
                      </>
                    }
                  >
                    <Show when={targetLine() !== null || detailText() !== ""}>
                      <div class="approval__fact-row">
                        <Show when={targetLine()}>
                          {(line) => (
                            <p class="approval__computer">
                              <Icon name="monitor" size="xs" />
                              {line()}
                            </p>
                          )}
                        </Show>
                        <Show when={detailText()}>{copyControl()}</Show>
                      </div>
                    </Show>
                    <Show when={cleanWorkTitle(props.approval.subagent_title)}>
                      {(title) => (
                        <p class="approval__source">
                          {t("approval.subagent", { title: escapeControls(title()) })}
                        </p>
                      )}
                    </Show>
                    <Show when={copyFailed()}>
                      <p class="approval__copy-error" role="status">
                        {t("approval.copyFailed")}
                      </p>
                    </Show>
                    {commandBody(false)}
                    <Show when={cwd()}>
                      {(path) => (
                        <p class="approval__cwd">
                          {t("approval.cwd", { path: escapeControls(path()) })}
                        </p>
                      )}
                    </Show>
                    {cautionsList()}
                    {attributionLine()}
                  </Show>
                </div>
              </Show>
            </article>
          }
        >
          <article
            class="approval"
            aria-live="polite"
            data-approval={props.approval.approval}
            data-wait-card={props.approval.approval}
            tabindex={-1}
          >
            <header class="approval__head">
              <BotAvatar
                name={props.botName}
                picture={props.botPicture}
                state="waiting"
                showDot={false}
                size="sm"
              />
              <div class="approval__head-text">
                <h2>{headline()}</h2>
                <Show when={attributedQuote()}>
                  {(said) => (
                    <p class="approval__quote">
                      <Icon name="quote" size="sm" />
                      <span>{said()}</span>
                    </p>
                  )}
                </Show>
                <Show when={props.threadSource}>
                  {(source) => <ThreadSourceLink source={source()} />}
                </Show>
                <Show when={targetLine()}>
                  {(line) => (
                    <p class="approval__computer">
                      <Icon name="monitor" size="xs" />
                      {line()}
                    </p>
                  )}
                </Show>
                <Show when={server()}>
                  <p class="approval__source">{t("approval.server")}</p>
                </Show>
                <Show when={cleanWorkTitle(props.approval.subagent_title)}>
                  {(title) => (
                    <p class="approval__source">
                      {t("approval.subagent", { title: escapeControls(title()) })}
                    </p>
                  )}
                </Show>
              </div>
              {settingsButton()}
            </header>

            <Show when={computerPermission()}>
              <p class="approval__permission-body">{permissionBody()}</p>
              {permissionStatusList()}
              <Show when={guideFeedback()}>
                {(feedback) => (
                  <p class="approval__permission-note" role="status">
                    {feedback()}
                  </p>
                )}
              </Show>
              <Show when={permissionGuideNote()}>
                {(note) => (
                  <p class="approval__permission-note" id={permissionGuideNoteId}>
                    {note()}
                  </p>
                )}
              </Show>
            </Show>

            <Show when={appApproval()}>
              <AppApprovalBody body={appBody()} showIntro={showAppAccessIntro()} />
            </Show>

            <Show when={!computerPermission() && !appApproval() && detailsOpen() && hasDetails()}>
              <div class="approval__action">
                <div class="approval__fact-row">
                  <span class={`approval__fact${server() ? " mono" : ""}`}>
                    <Show when={COMMAND_TOOLS.has(props.approval.tool) && !server()}>
                      <Icon name="terminal" size="sm" />
                    </Show>
                    {displayFact()}
                    <Show when={shortCwd()}>
                      {(dir) => <span class="approval__fact-cwd"> · {dir()}</span>}
                    </Show>
                  </span>
                  <div class="approval__command-tools">
                    <Show when={detailText()}>{copyControl()}</Show>
                    <Button
                      variant="link"
                      size="sm"
                      class="approval__toggle"
                      ariaExpanded={true}
                      ariaControls={summaryId}
                      iconEnd="chevron-up"
                      onClick={toggleDetails}
                    >
                      {t("approval.showLess")}
                    </Button>
                  </div>
                </div>
                <Show when={copyFailed()}>
                  <p class="approval__copy-error" role="status">
                    {t("approval.copyFailed")}
                  </p>
                </Show>
                <div id={summaryId} class="approval__details">
                  {commandBody(true)}
                  <Show when={cwd()}>
                    {(path) => (
                      <p class="approval__cwd">
                        {t("approval.cwd", { path: escapeControls(path()) })}
                      </p>
                    )}
                  </Show>
                </div>
              </div>
            </Show>

            <Show when={!computerPermission() && !appApproval()}>
              {cautionsList()}
              {attributionLine()}
            </Show>

            <Show when={!computerPermission() && !appApproval() && !detailsOpen() && hasDetails()}>
              <div class="approval__disclosure">
                <Button
                  variant="link"
                  size="sm"
                  class="approval__toggle"
                  ariaExpanded={false}
                  ariaControls={summaryId}
                  iconEnd="chevron-down"
                  onClick={toggleDetails}
                >
                  {t("approval.viewDetails")}
                </Button>
                <div id={summaryId} class="approval__details approval__details--collapsed" hidden />
              </div>
            </Show>

            <Show when={offeredScope()}>{(line) => <p class="approval__scope">{line()}</p>}</Show>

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
                  when={computerPermission()}
                  fallback={
                    <Show
                      when={appApproval()}
                      fallback={
                        <>
                          <Show
                            when={firstUse()}
                            fallback={
                              <>
                                <Button
                                  variant="primary"
                                  disabled={
                                    props.pending ||
                                    props.offline === true ||
                                    !isAnswerable(props.approval)
                                  }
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
                                    disabled={
                                      props.pending ||
                                      props.offline === true ||
                                      !isAnswerable(props.approval)
                                    }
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
                              disabled={
                                props.pending ||
                                props.offline === true ||
                                !isAnswerable(props.approval)
                              }
                              onClick={() => props.onDecide(props.approval, true, false)}
                            >
                              {firstUsePrimaryLabel()}
                            </Button>
                            <Show when={lastingOffered()}>
                              <Button
                                disabled={
                                  props.pending ||
                                  props.offline === true ||
                                  !isAnswerable(props.approval)
                                }
                                onClick={() => props.onDecide(props.approval, true, true)}
                              >
                                {allowAllBotsLabel()}
                              </Button>
                            </Show>
                          </Show>
                          <Button
                            variant="quiet"
                            class="approval__deny"
                            disabled={
                              props.pending ||
                              props.offline === true ||
                              !isAnswerable(props.approval)
                            }
                            onClick={() => props.onDecide(props.approval, false, false)}
                          >
                            {t("chat.approval.deny")}
                          </Button>
                        </>
                      }
                    >
                      {appActions()}
                    </Show>
                  }
                >
                  <Show
                    when={showPermissionGuideButton() && props.onPermissionGuide}
                    fallback={
                      <>
                        <Button
                          variant="primary"
                          disabled={
                            props.pending || props.offline === true || !isAnswerable(props.approval)
                          }
                          onClick={() => props.onDecide(props.approval, true, false)}
                        >
                          {targetIsWindows()
                            ? t("approval.permission.windowsContinue")
                            : t("approval.permission.continue")}
                        </Button>
                        <Show when={showPermissionGuideButton()}>
                          <Button
                            disabled
                            ariaDescribedBy={
                              permissionGuideNote() !== null ? permissionGuideNoteId : undefined
                            }
                          >
                            {t("approval.permission.guide")}
                          </Button>
                        </Show>
                      </>
                    }
                  >
                    <Button
                      variant="primary"
                      disabled={
                        props.pending ||
                        props.offline === true ||
                        !isAnswerable(props.approval) ||
                        guideBusy()
                      }
                      onClick={() => void requestPermissionGuide()}
                    >
                      {guideBusy()
                        ? t("approval.permission.guideOpening")
                        : t("approval.permission.guide")}
                    </Button>
                    <Button
                      disabled={
                        props.pending || props.offline === true || !isAnswerable(props.approval)
                      }
                      onClick={() => props.onDecide(props.approval, true, false)}
                    >
                      {targetIsWindows()
                        ? t("approval.permission.windowsContinue")
                        : t("approval.permission.continue")}
                    </Button>
                  </Show>
                  <Button
                    variant="quiet"
                    class="approval__deny"
                    disabled={
                      props.pending || props.offline === true || !isAnswerable(props.approval)
                    }
                    onClick={() => props.onDecide(props.approval, false, false)}
                  >
                    {targetIsWindows()
                      ? t("approval.permission.windowsNotNow")
                      : t("approval.permission.notNow")}
                  </Button>
                </Show>
              </div>
              {stackNavigation()}
            </Show>
          </article>
        </Show>
      }
    >
      {(draft) => (
        <article
          class="approval approval--draft"
          aria-live="polite"
          data-approval={props.approval.approval}
          data-wait-card={props.approval.approval}
          tabindex={-1}
        >
          <OutgoingDraftCard
            draft={draft()}
            cardKey={props.approval.approval}
            decided={props.approval.decided}
            decidedValues={props.approval.decided_outgoing_draft}
            expired={props.approval.expired}
            pending={props.pending}
            offline={props.offline === true}
            editable={props.draftEditable !== false}
            editingAllowed={props.draftEditableCheck}
            showOldServerHint={props.draftEditable === false}
            canAnswer={isAnswerable(props.approval)}
            unavailable={props.readOnly === true}
            botName={props.botName}
            botPicture={props.botPicture}
            subagentTitle={props.approval.subagent_title}
            threadSource={props.threadSource}
            headerAction={settingsButton()}
            initialValues={props.initialDraft}
            onDraftChange={props.onDraftChange}
            onTakeOver={props.onTakeOver}
            onSend={(values) =>
              props.onDecide(props.approval, true, false, draftEditableNow() ? values : undefined)
            }
            onDecline={() => props.onDecide(props.approval, false, false)}
          />
          <Show when={total() > 1 && isAnswerable(props.approval) && !props.readOnly}>
            <div class="approval__stack">
              <span class="approval__stack-place" role="status">
                {t("approval.stack.position", { position: place(), total: total() })}
              </span>
              <IconButton
                icon="chevron-left"
                size="sm"
                variant="quiet"
                label={t("approval.stack.previous")}
                disabled={place() <= 1}
                onClick={() => props.onNavigate?.(place() - 2)}
              />
              <IconButton
                icon="chevron-right"
                size="sm"
                variant="quiet"
                label={t("approval.stack.next")}
                disabled={place() >= total()}
                onClick={() => props.onNavigate?.(place())}
              />
            </div>
          </Show>
        </article>
      )}
    </Show>
  );
}
