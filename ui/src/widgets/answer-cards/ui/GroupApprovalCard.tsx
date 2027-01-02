import { createEffect, createSignal, createUniqueId, For, Show, untrack } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { ApprovalAudienceView, BotPicture, Computer, OutgoingDraftValues } from "@/shared/api";
import {
  hasActiveDesktopSession,
  type MessageKey,
  permissionKind,
  permissionState,
  t,
} from "@/shared/i18n";
import {
  type ApprovalNoticeKind,
  approvalFactLine,
  approvalIntent,
  approvalNoticeKind,
  clippedText,
  formatApprovalCwd,
  hasReadableApprovalFact,
  httpFillHost,
  isVaultFillApproval,
  oneLine,
  outgoingDraftSourceLabel,
  rawApprovalDetail,
  splitShellCommandSteps,
  type VisibleApprovalCaution,
  visibleApprovalCautions,
  visibleExternalHosts,
} from "@/shared/lib/chat";
import { computerDisplayName, isWindowsComputer } from "@/shared/lib/computers";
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
const COMMAND_TOOLS = new Set(["shell", "process_start", "run_skill_script"]);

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

interface GroupApprovalCardProps {
  approval: ApprovalAudienceView & { expired?: boolean };
  botName: string;
  botPicture?: BotPicture | null;
  // The signed-in reader, so an older Space without the direct flag still
  // recognizes the direct owner.
  viewer?: string;
  waitingName: string;
  position?: number;
  total?: number;
  onNavigate?: (position: number) => void;
  canAnswer?: boolean;
  pending?: boolean;
  offline?: boolean;
  draftEditable?: boolean;
  // Reads that same capability at call time, so a change that did not re-render
  // the card still stops a send of local edits.
  draftEditableCheck?: () => boolean;
  initialDraft?: Partial<OutgoingDraftValues>;
  onDraftChange?: (values: OutgoingDraftValues) => void;
  onTakeOver?: () => void;
  // The source Thread a Group main-stream card belongs to. Absent inside a
  // Thread and on a Board, so those draw nothing.
  threadSource?: ApprovalThreadSource;
  computers?: Computer[];
  computer?: Computer | null;
  onPermissionGuide?: (
    approval: ApprovalAudienceView,
    permission: string,
  ) => Promise<string | null> | undefined;
  onDecide?: (
    approval: ApprovalAudienceView,
    allow: boolean,
    outgoingDraft?: OutgoingDraftValues,
    lasting?: boolean,
  ) => void;
}

// The Group audience projection: concise headline, 1-line fact + foldable raw
// detail, destructive-only caution pills, and compact single-row settled state.
export default function GroupApprovalCard(props: GroupApprovalCardProps) {
  const summaryId = createUniqueId();
  const permissionGuideNoteId = createUniqueId();
  const intent = () => approvalIntent(props.approval);
  // Shared cards keep the real command open by default so no untrusted
  // details hide behind a fold.
  const defaultOpen = () => true;

  const [detailsOpen, setDetailsOpen] = createSignal(untrack(() => defaultOpen()));
  const [settledOpen, setSettledOpen] = createSignal(false);
  const [copyFailed, setCopyFailed] = createSignal(false);
  const [guideBusy, setGuideBusy] = createSignal(false);
  const [guideFeedback, setGuideFeedback] = createSignal<string | null>(null);
  let commandElement: HTMLElement | undefined;

  createEffect(
    () => ({ id: props.approval.approval, openByDefault: defaultOpen() }),
    (next, previous) => {
      if (previous !== undefined && previous.id !== next.id) {
        setDetailsOpen(next.openByDefault);
        setSettledOpen(false);
        setCopyFailed(false);
        setGuideBusy(false);
        setGuideFeedback(null);
      }
    },
  );

  const toggleDetails = () => {
    const next = !detailsOpen();
    setDetailsOpen(next);
    setCopyFailed(false);
  };

  const onCopyResult = (outcome: "copied" | "failed") => {
    setCopyFailed(outcome === "failed");
    if (outcome === "failed") {
      queueMicrotask(() => selectElementText(commandElement));
    }
  };

  const external = () => props.approval.server !== undefined && props.approval.server !== null;
  const tool = () => toolDisplayName(props.approval.tool, external());
  const computerPermission = () => props.approval.reason === "computer_permission";
  const appKind = () => appApprovalKind(props.approval.reason);
  const appAccess = () => appKind() === "access";
  const appForeground = () => appKind() === "foreground";
  const appApproval = () => appKind() !== null;
  const targetComputer = () => {
    const id = props.approval.computer;
    const listed = props.computers?.find((computer) => computer.id === id);
    if (listed) return listed;
    return props.computer && props.computer.id === id ? props.computer : null;
  };
  const targetComputerName = () => {
    const known = targetComputer();
    if (!known || known.name.trim() === "") return null;
    const name = computerDisplayName(
      known,
      props.computers?.length ? props.computers : [known],
    ).trim();
    return name || null;
  };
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
  const permissionRows = () => {
    const rows = [
      {
        key: "accessibility",
        label: targetIsWindows()
          ? permissionKind("accessibility", true)
          : t("approval.permission.accessibility"),
        granted: accessibilityGranted(),
      },
    ];
    if (needsScreenRecording()) {
      rows.push({
        key: "screen_recording",
        label: targetIsWindows()
          ? permissionKind("screen_recording", true)
          : t("approval.permission.screenRecording"),
        granted: permissionGranted(["screen_recording"]),
      });
    }
    return rows;
  };
  const requiredPermission = (): string | null => {
    if (!accessibilityGranted()) return "accessibility";
    if (needsScreenRecording() && !permissionGranted(["screen_recording"])) {
      return "screen_recording";
    }
    return null;
  };
  const showPermissionGuideButton = () =>
    props.canAnswer === true &&
    !targetIsWindows() &&
    !targetUsesAtspi() &&
    requiredPermission() !== null;
  const permissionTitle = () => {
    if (!targetIsWindows()) return t("approval.permission.title");
    const computer = targetComputerName();
    return computer
      ? t("approval.permission.windowsLockedTitle", { computer })
      : t("approval.permission.windowsLockedTitleUnnamed");
  };
  const permissionGuideNote = (): string | null => {
    if (!showPermissionGuideButton()) return null;
    if (!props.onPermissionGuide) return t("approval.permission.guideUnavailable");
    return null;
  };
  const permissionBody = () => {
    const computer = targetComputerName();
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
    const permission = requiredPermission();
    if (
      permission === null ||
      guideBusy() ||
      props.pending ||
      !props.canAnswer ||
      !props.onPermissionGuide
    ) {
      return;
    }
    setGuideBusy(true);
    setGuideFeedback(null);
    try {
      const message = await props.onPermissionGuide(props.approval, permission);
      const trimmed = typeof message === "string" ? message.trim() : "";
      setGuideFeedback(trimmed !== "" ? trimmed : t("computer.permissions.guideOpened"));
    } catch (reason) {
      setGuideFeedback(invalidArgumentReason(reason) ?? t("computer.permissions.failed"));
    } finally {
      setGuideBusy(false);
    }
  };
  const appName = () => escapeControls(props.approval.app?.app_name ?? "");
  const appBody = () => appApprovalBody(appKind(), props.approval.app);
  // The Space offers a lasting AppGrant only when this card may set one (the
  // machine owner's watched or attended answer); an unattended or shared Run
  // offers none. The audience projection names whether this reader may give it.
  const appGrantOffered = () => {
    const scope = props.approval.lasting_scope;
    return scope !== undefined && scope !== null && "app_grant" in scope;
  };
  const appLasting = () => appApproval() && props.approval.can_last === true && appGrantOffered();
  // Group approval cards always keep the system-authored headline and show any
  // model-authored intent underneath as a quiet attributed quote.
  const headline = () =>
    computerPermission()
      ? permissionTitle()
      : appAccess() && props.approval.app
        ? t("approval.headline.appAccess", { app_name: appName() })
        : appForeground() && props.approval.app
          ? t("approval.headline.appForeground", { app_name: appName() })
          : t("group.approval.headline", { name: props.botName, tool: tool() });
  const noticeKind = () => approvalNoticeKind(props.approval, props.viewer);
  const draftEditableNow = () =>
    props.draftEditable !== false && (props.draftEditableCheck?.() ?? true);
  const noticeText = (kind: ApprovalNoticeKind, name: string) => {
    if (kind === "cover") return t("group.approval.canCover", { name });
    if (kind === "owner") return t("group.approval.waitingOwner", { name });
    if (kind === "manager") return t("group.approval.waitingManager", { name });
    return t("group.approval.waiting", { name });
  };

  const factLine = () => approvalFactLine(props.approval);
  const displayFact = () => factLine() ?? tool();
  const cwd = () => props.approval.cwd || null;
  const shortCwd = () => formatApprovalCwd(cwd());
  const detailText = () => rawApprovalDetail(props.approval, tool());
  const hasDetails = () =>
    !appApproval() && !computerPermission() && (detailText() !== "" || cwd() !== null);
  const shellCommand = () => !external() && SHELL_COMMAND_TOOLS.has(props.approval.tool);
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

  const outcome = () => {
    if (props.approval.decided === true) {
      return computerPermission() && targetIsWindows()
        ? t("approval.permission.windowsContinued")
        : t("approval.outcome.allowed");
    }
    if (props.approval.decided === false) {
      return computerPermission() && targetIsWindows()
        ? t("approval.permission.windowsCanceled")
        : t("approval.outcome.denied");
    }
    return props.approval.expired ? t("approval.outcome.expired") : null;
  };
  const outcomeMark = () => {
    if (props.approval.decided === false) return "x";
    if (props.approval.decided === true) return "check";
    return "clock";
  };
  const settledTitle = () =>
    (computerPermission() ? permissionTitle() : null) ??
    (appApproval() && props.approval.app ? headline() : null) ??
    intent() ??
    (hasReadableApprovalFact(props.approval) ? factLine() : null) ??
    (detailText() ? clippedText(oneLine(detailText()), 48) : null) ??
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

  const total = () => props.total ?? 0;
  const place = () => (props.position ?? 0) + 1;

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

  return (
    <Show
      when={props.approval.outgoing_draft}
      fallback={
        <Show
          when={outcome() === null}
          fallback={
            <article
              class="approval approval--group approval--settled"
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
                  <Show when={appBody()}>
                    {(body) => <p class="approval__app-body">{body()}</p>}
                  </Show>
                  <Show when={detailText() !== ""}>
                    <div class="approval__fact-row">
                      <span />
                      {copyControl()}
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
                  <Show when={hasReviewAttribution(props.approval)}>
                    <ApprovalAttribution approval={props.approval} />
                  </Show>
                </div>
              </Show>
            </article>
          }
        >
          <article
            class={`approval approval--group${props.canAnswer === true ? "" : " approval--group-readonly"}`}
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
                <Show when={!appApproval() && !computerPermission() && intent()}>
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
                <Show when={cleanWorkTitle(props.approval.subagent_title)}>
                  {(title) => (
                    <p class="approval__source">
                      {t("approval.subagent", { title: escapeControls(title()) })}
                    </p>
                  )}
                </Show>
              </div>
            </header>

            <Show when={computerPermission()}>
              <p class="approval__permission-body">{permissionBody()}</p>
              <Show when={targetComputer() !== null}>
                <ul class="approval__permissions" aria-label={t("approval.permission.status")}>
                  <For each={permissionRows()}>
                    {(row) => (
                      <li class="approval__permission" data-permission={row.key}>
                        <span class="approval__permission-label">{row.label}</span>
                        <span class="approval__permission-sep">
                          {t("approval.permission.separator")}
                        </span>
                        <span
                          class={`approval__permission-state${
                            row.granted ? " approval__permission-state--granted" : ""
                          }`}
                        >
                          {targetIsWindows()
                            ? permissionState(row.granted ? "granted" : "denied", true)
                            : t(
                                row.granted
                                  ? "approval.permission.granted"
                                  : "approval.permission.notGranted",
                              )}
                        </span>
                      </li>
                    )}
                  </For>
                </ul>
              </Show>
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

            <AppApprovalBody body={appBody()} />

            <Show when={!appApproval() && !computerPermission() && detailsOpen() && hasDetails()}>
              <div class="approval__action">
                <div class="approval__fact-row">
                  <span class={`approval__fact${external() ? " mono" : ""}`}>
                    <Show when={COMMAND_TOOLS.has(props.approval.tool) && !external()}>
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

            {cautionsList()}
            <Show when={hasReviewAttribution(props.approval)}>
              <ApprovalAttribution approval={props.approval} />
            </Show>
            <Show when={noticeKind()}>
              {(kind) => (
                <p
                  class={`request__notice${kind() === "cover" ? " request__notice--cover" : ""}`}
                  role="status"
                >
                  <Show when={kind() === "owner"}>
                    <Icon name="lock" size="sm" />
                  </Show>
                  {noticeText(kind(), props.waitingName)}
                </p>
              )}
            </Show>

            <Show when={!appApproval() && !computerPermission() && !detailsOpen() && hasDetails()}>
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
            <Show when={props.canAnswer}>
              <div class="approval__actions">
                <Show
                  when={computerPermission()}
                  fallback={
                    <Show
                      when={appKind()}
                      fallback={
                        <>
                          <Button
                            variant="primary"
                            disabled={props.pending || props.offline === true}
                            onClick={() => props.onDecide?.(props.approval, true)}
                          >
                            {t("chat.approval.allowOnce")}
                          </Button>
                          <Button
                            variant="quiet"
                            class="approval__deny"
                            disabled={props.pending || props.offline === true}
                            onClick={() => props.onDecide?.(props.approval, false)}
                          >
                            {t("chat.approval.deny")}
                          </Button>
                        </>
                      }
                    >
                      {(kind) => (
                        <AppApprovalActions
                          kind={kind()}
                          lasting={appLasting()}
                          disabled={props.pending || props.offline === true}
                          onAllow={(lasting) =>
                            appLasting()
                              ? props.onDecide?.(props.approval, true, undefined, lasting)
                              : props.onDecide?.(props.approval, true)
                          }
                          onDeny={() => props.onDecide?.(props.approval, false)}
                        />
                      )}
                    </Show>
                  }
                >
                  <Show
                    when={showPermissionGuideButton() && props.onPermissionGuide}
                    fallback={
                      <>
                        <Button
                          variant="primary"
                          disabled={props.pending || props.offline === true}
                          onClick={() => props.onDecide?.(props.approval, true)}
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
                      disabled={props.pending || props.offline === true || guideBusy()}
                      onClick={() => void requestPermissionGuide()}
                    >
                      {guideBusy()
                        ? t("approval.permission.guideOpening")
                        : t("approval.permission.guide")}
                    </Button>
                    <Button
                      disabled={props.pending || props.offline === true}
                      onClick={() => props.onDecide?.(props.approval, true)}
                    >
                      {targetIsWindows()
                        ? t("approval.permission.windowsContinue")
                        : t("approval.permission.continue")}
                    </Button>
                  </Show>
                  <Button
                    variant="quiet"
                    class="approval__deny"
                    disabled={props.pending || props.offline === true}
                    onClick={() => props.onDecide?.(props.approval, false)}
                  >
                    {targetIsWindows()
                      ? t("approval.permission.windowsNotNow")
                      : t("approval.permission.notNow")}
                  </Button>
                </Show>
              </div>
            </Show>
            <Show when={total() > 1}>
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
        </Show>
      }
    >
      {(draft) => (
        <article
          class={`approval approval--group approval--draft${props.canAnswer === true ? "" : " approval--group-readonly"}`}
          aria-live="polite"
          data-approval={props.approval.approval}
          data-wait-card={props.approval.approval}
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
              <h2>
                {t("outgoingDraft.headline", {
                  source: escapeControls(outgoingDraftSourceLabel(draft().source)),
                })}
              </h2>
              <Show when={props.threadSource}>
                {(source) => <ThreadSourceLink source={source()} />}
              </Show>
              <Show when={tool()}>
                <p class="approval__source">
                  {t("group.approval.headline", { name: props.botName, tool: tool() })}
                </p>
              </Show>
              <Show when={cleanWorkTitle(props.approval.subagent_title)}>
                {(title) => (
                  <p class="approval__source">
                    {t("approval.subagent", { title: escapeControls(title()) })}
                  </p>
                )}
              </Show>
            </div>
          </header>
          <OutgoingDraftCard
            embedded
            draft={draft()}
            cardKey={props.approval.approval}
            decided={props.approval.decided}
            decidedValues={props.approval.decided_outgoing_draft}
            expired={props.approval.expired}
            pending={props.pending}
            offline={props.offline === true}
            editable={props.draftEditable !== false}
            editingAllowed={props.draftEditableCheck}
            showOldServerHint={props.draftEditable === false && props.canAnswer === true}
            canAnswer={props.canAnswer === true}
            noticeKind={noticeKind()}
            waitingName={props.waitingName}
            initialValues={props.initialDraft}
            onDraftChange={props.onDraftChange}
            onTakeOver={props.onTakeOver}
            onSend={(values) =>
              props.onDecide?.(props.approval, true, draftEditableNow() ? values : undefined)
            }
            onDecline={() => props.onDecide?.(props.approval, false)}
          />
          <Show when={total() > 1 && outcome() === null}>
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
