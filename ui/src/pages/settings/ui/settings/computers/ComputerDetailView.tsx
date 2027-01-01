// One Computer's detail page: its identity and state, rename editor, Bots,
// permissions, the one Advanced fold, and the confirmations that stop, reset,
// or remove it. The section owns which Computer is open and the page
// navigation; this view owns the page's drafts, menu, and focus handbacks.
import { createSignal, For, onCleanup, Show } from "solid-js";
import { type Computer, computerOffersScreen } from "@/shared/api";
import { localSpacePage } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import {
  canEditComputerUpdatePolicy,
  computerUpdateHandedOff,
  createComputerUpdateFollow,
  followedComputerUpdateView,
  missingCapabilityExplanation,
} from "@/shared/lib/computers";
import {
  computeDrainingReason,
  formatCreditsHourlyRate,
  formatHourlyRate,
} from "@/shared/lib/usage";
import ActionMenu from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
import { ComputerUpdateControls, ComputerUpdatePolicyControl } from "@/widgets/computer-update";
import ComputerBotsSection from "./ComputerBotsSection";
import ComputerInfoSection from "./ComputerInfoSection";
import ComputerPermissionSection from "./ComputerPermissionSection";
import ComputerProcessesSection from "./ComputerProcessesSection";
import ComputerRecoverySection from "./ComputerRecoverySection";
import { ComputerPolicySection, ComputerScreenSection } from "./ComputerRuntimeSection";
import ComputerWorkspaceSection from "./ComputerWorkspaceSection";
import { kindOf, rowActionLabel, sharingOf, sshAddress, testSshConnection } from "./presentation";
import SshUpgradeSection from "./SshUpgradeSection";
import type {
  ComputersDetailState,
  ComputersViewContext,
  PolicyDraft,
  ScreenGeometryDraft,
  WorkspaceDraft,
} from "./types";

export default function ComputerDetailView(props: {
  ctx: ComputersViewContext;
  computer: () => Computer;
}) {
  const ctx = props.ctx;
  const { computer } = props;
  const sectionProps = ctx.props;
  const { model, pairing, state } = ctx;
  const {
    armedReset,
    setArmedReset,
    setArmedDesktopDelete,
    armedDesktopStop,
    setArmedDesktopStop,
    renaming,
    setRenaming,
    renameDraft,
    setRenameDraft,
    setArmedComputerRevoke,
    setArmedSshDelete,
    selectedComputer,
  } = state;
  const { savingRename, setSavingRename } = ctx;
  const {
    pairedId,
    connecting,
    setConnected,
    setPairedHere,
    setPairedId,
    setConnectFailed,
    setConnecting,
    isThisComputer,
    localSpaceOwn,
    connectFailed,
    thisComputerOnline,
    bridge,
    pairingBridge,
    reconnectThisComputer,
  } = pairing;

  // Transient detail state belongs to one Computer id: the page is keyed by
  // id, so selecting another Computer starts fresh, while a list refresh with
  // fresh objects for the same id keeps the reader's draft, refusal, and
  // feedback.
  const [workspaceDraft, setWorkspaceDraft] = createSignal<WorkspaceDraft | null>(null);
  const [workspaceError, setWorkspaceError] = createSignal<string | null>(null);
  const [workspaceSaving, setWorkspaceSaving] = createSignal(false);
  const [workspaceOpening, setWorkspaceOpening] = createSignal(false);
  const [workspaceOpenError, setWorkspaceOpenError] = createSignal<string | null>(null);
  const [permissionBusy, setPermissionBusy] = createSignal<string | null>(null);
  const [permissionFeedback, setPermissionFeedback] = createSignal<string | null>(null);
  const [policyDraft, setPolicyDraft] = createSignal<PolicyDraft | null>(null);
  const [policyError, setPolicyError] = createSignal<string | null>(null);
  const [screenGeometryDraft, setScreenGeometryDraft] = createSignal<ScreenGeometryDraft | null>(
    null,
  );
  const [openDevice, setOpenDevice] = createSignal<string | null>(null);
  let renameInputElement: HTMLInputElement | undefined;
  let renameFormElement: HTMLFieldSetElement | undefined;
  let alive = true;
  onCleanup(() => {
    alive = false;
  });

  const detailState: ComputersDetailState = {
    workspace: {
      workspaceDraft,
      setWorkspaceDraft,
      workspaceError,
      setWorkspaceError,
      workspaceSaving,
      setWorkspaceSaving,
      workspaceOpening,
      setWorkspaceOpening,
      workspaceOpenError,
      setWorkspaceOpenError,
    },
    permission: {
      permissionBusy,
      setPermissionBusy,
      permissionFeedback,
      setPermissionFeedback,
    },
    runtime: {
      policyDraft,
      setPolicyDraft,
      policyError,
      setPolicyError,
      screenGeometryDraft,
      setScreenGeometryDraft,
    },
  };

  // The page is keyed by Computer id, so one follow serves this machine and
  // ends with the page. Every read lands in the shared list, so each block of
  // the page follows the update with it; a refusal to start one is the
  // dialog's banner, which the model owns, so the controls add nothing.
  const updateFollow = createComputerUpdateFollow({
    apply: (computer) => sectionProps.onApplyComputerUpdate(computer),
    read: (computer) => sectionProps.onReadComputer(computer),
    setPolicy: async (computer, policy) => {
      const target = sectionProps.computers.find((known) => known.id === computer);
      if (target === undefined) return null;
      sectionProps.onNote(null);
      if (!(await sectionProps.onSetComputerUpdatePolicy(target, policy))) return null;
      sectionProps.onNote("settings.computers.updatePolicy.saved");
      return sectionProps.computers.find((known) => known.id === computer) ?? target;
    },
  });
  const shownComputer = () =>
    followedComputerUpdateView(
      computer(),
      updateFollow.liveOf(computer().id),
      updateFollow.result(),
    );

  const {
    computeSupported,
    computeRate,
    displayName,
    statusTone,
    statusText,
    resettable,
    canWake,
    canStop,
    canMakeExclusive,
    removalOf,
    removalLabel,
    removalConfirm,
    removalHint,
    removalArmed,
    stopConfirmCopy,
    stopHintCopy,
    resetConfirmCopy,
    resetHintCopy,
  } = model;

  function focusRenameInput() {
    queueMicrotask(() => {
      if (renameInputElement?.isConnected) renameInputElement.focus();
    });
  }

  function setRenameInput(element: HTMLInputElement | undefined) {
    renameInputElement = element ?? undefined;
    if (element?.isConnected) focusRenameInput();
  }

  function renameEditorOwnsFocus() {
    return (
      renameFormElement?.isConnected === true &&
      (document.activeElement === document.body ||
        renameFormElement.contains(document.activeElement))
    );
  }

  function beginRename(target: Computer) {
    setRenaming(target.id);
    setRenameDraft(target.name);
    focusRenameInput();
  }

  function cancelRename(restoreFocus = true) {
    const target = renaming();
    setRenaming(null);
    setRenameDraft("");
    if (restoreFocus && target !== null) ctx.focusMenuTrigger(target);
  }

  async function saveRename() {
    const target = renaming();
    const name = renameDraft().trim();
    if (target === null || name === "" || sectionProps.busy || savingRename()) return;
    const current = sectionProps.computers.find((known) => known.id === target);
    // The page belongs to one identity. A read that replaced it while the
    // editor was open must not write a different machine's name.
    if (!current) {
      cancelRename();
      return;
    }
    // Every Computer renames on the Server, so every device reads the same
    // name; an SSH Computer's name changes through its own command.
    const ssh = current.kind === "ssh";
    sectionProps.onNote(null);
    setSavingRename(true);
    let saved = false;
    try {
      saved = ssh
        ? await sectionProps.onUpdateSsh({ computer: target, name })
        : await sectionProps.onRename(target, name);
    } finally {
      setSavingRename(false);
    }
    if (!renameFormElement?.isConnected) return;
    if (saved) {
      sectionProps.onNote(
        ssh ? "settings.computers.ssh.updated" : "settings.computers.rename.done",
      );
      if (renameDraft().trim() === name) cancelRename(renameEditorOwnsFocus());
      else if (document.activeElement === document.body) focusRenameInput();
    } else if (renameEditorOwnsFocus()) {
      // A refused write keeps the draft in its editor; the Rename trigger does
      // not exist until that editor closes.
      focusRenameInput();
    }
  }

  function onRenameEditorKey(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    event.preventDefault();
    event.stopPropagation();
    if (!savingRename()) cancelRename();
  }

  // An exclusive Computer refuses a second Bot, so making it shared is how its
  // owner lets another one use it; sharing may return to one Bot only while
  // that Bot is alone on the machine.
  async function updateComputerSharing(target: Computer, sharing: Computer["sharing"]) {
    if (sectionProps.busy) return;
    sectionProps.onNote(null);
    const saved =
      target.kind === "ssh"
        ? await sectionProps.onUpdateSsh({ computer: target.id, sharing })
        : await sectionProps.onShare(target.id, sharing);
    if (saved && alive && computer().id === target.id) {
      sectionProps.onNote(
        sharing === "shared"
          ? "settings.computers.share.done"
          : "settings.computers.makeExclusive.done",
      );
    }
  }

  async function revokeComputer(target: string) {
    if (sectionProps.busy) return;
    sectionProps.onNote(null);
    if (await sectionProps.onRevoke(target)) {
      setArmedComputerRevoke(null);
      // Revoking this machine's own record also voids the shell state this
      // page read Connected from. Revoking any other Computer must leave this
      // machine's identity and pairing untouched.
      if (target === pairedId()) {
        setConnected(false);
        setPairedHere(false);
        setPairedId(null);
        setConnectFailed(false);
        setConnecting(false);
      }
      sectionProps.onNote("settings.computers.remove.done");
    }
  }

  async function reset(target: string) {
    if (sectionProps.busy) return;
    if (await sectionProps.onReset(target)) {
      if (!alive || computer().id !== target) return;
      setArmedReset(null);
      sectionProps.onNote("settings.computers.reset.done");
    }
  }

  async function deleteDesktop(target: string) {
    if (sectionProps.busy) return;
    sectionProps.onNote(null);
    if (await sectionProps.onDelete(target)) {
      setArmedDesktopDelete(null);
      sectionProps.onNote("settings.computers.hosted.delete.done");
    }
  }

  // The Space removes an SSH Computer's sealed credential in the same
  // transaction that deletes the record.
  async function deleteSsh(target: string) {
    if (sectionProps.busy) return;
    sectionProps.onNote(null);
    if (await sectionProps.onDelete(target)) {
      setArmedSshDelete(null);
      sectionProps.onNote("settings.computers.ssh.delete.done");
    }
  }

  async function stopDesktop(target: string) {
    if (sectionProps.busy) return;
    if (await sectionProps.onStop(target)) {
      if (alive && computer().id === target) setArmedDesktopStop(null);
    }
  }

  function toggleDevice(target: string) {
    setOpenDevice((current) => (current === target ? null : target));
  }

  function renderRenameEditor(target: () => Computer) {
    const inputId = () => `computer-rename-${target().id}`;
    return (
      <Show when={renaming() === target().id}>
        <fieldset
          class="computer-device__rename"
          aria-label={t("settings.computers.rename")}
          ref={(element) => {
            renameFormElement = element;
          }}
          onKeyDown={onRenameEditorKey}
        >
          <Field label={t("settings.computers.rename.name")} forId={inputId()}>
            <Input
              ref={setRenameInput}
              id={inputId()}
              name="computer_rename"
              maxlength={64}
              value={renameDraft()}
              onInput={(event) => setRenameDraft(event.currentTarget.value)}
              onKeyDown={(event) => {
                if (event.key !== "Enter") return;
                event.preventDefault();
                void saveRename();
              }}
            />
          </Field>
          <SubpageFormFoot
            cancelLabel={t("common.cancel")}
            onCancel={() => cancelRename()}
            confirmLabel={t("common.save")}
            busy={sectionProps.busy || savingRename()}
            confirmDisabled={renameDraft().trim() === ""}
            onConfirm={() => void saveRename()}
          />
        </fieldset>
      </Show>
    );
  }

  function renderConfirmations(target: () => Computer) {
    return (
      <div class="computer-device__confirmations">
        <Show when={canStop(target())}>
          <InlineConfirm
            armed={armedDesktopStop() === target().id}
            label={t("settings.computers.hosted.stop")}
            confirmLabel={stopConfirmCopy(target())}
            hint={stopHintCopy(target())}
            hiddenTrigger
            tone="neutral"
            disabled={sectionProps.busy}
            fallback={() => ctx.menuTriggers.get(target().id)}
            onArm={() => ctx.armDesktopStop(target().id)}
            onCancel={() => setArmedDesktopStop(null)}
            onConfirm={() => stopDesktop(target().id)}
          />
        </Show>
        <Show when={resettable(target())}>
          <InlineConfirm
            armed={armedReset() === target().id}
            label={t("bot.computer.reset")}
            confirmLabel={resetConfirmCopy(target())}
            hint={resetHintCopy(target())}
            hiddenTrigger
            tone="neutral"
            disabled={sectionProps.busy}
            fallback={() => ctx.menuTriggers.get(target().id)}
            onArm={() => ctx.armReset(target().id)}
            onCancel={() => setArmedReset(null)}
            onConfirm={() => reset(target().id)}
          />
        </Show>
      </div>
    );
  }

  function renderRemoval(target: () => Computer) {
    const removal = () => removalOf(target());
    return (
      <Show when={removal()}>
        {(kind) => (
          <div class="computers-detail__remove">
            <InlineConfirm
              armed={removalArmed(kind(), target())}
              label={removalLabel(kind())}
              ariaLabel={rowActionLabel(removalLabel(kind()), displayName(target()))}
              confirmLabel={removalConfirm(kind(), target())}
              hint={removalHint(kind(), target())}
              actionVariant="ghost-danger"
              actionClass="computers-detail__remove-trigger"
              disabled={sectionProps.busy}
              fallback={() => ctx.addTrigger() ?? null}
              onArm={() => {
                if (kind() === "revoke") setArmedComputerRevoke(target().id);
                else if (kind() === "ssh") setArmedSshDelete(target().id);
                else setArmedDesktopDelete(target().id);
              }}
              onCancel={() => {
                if (kind() === "revoke") setArmedComputerRevoke(null);
                else if (kind() === "ssh") setArmedSshDelete(null);
                else setArmedDesktopDelete(null);
              }}
              onConfirm={() => {
                if (kind() === "revoke") return revokeComputer(target().id);
                if (kind() === "ssh") return deleteSsh(target().id);
                return deleteDesktop(target().id);
              }}
            />
          </div>
        )}
      </Show>
    );
  }

  function menuItems(target: Computer) {
    const name = displayName(target);
    return [
      ...(target.kind === "ssh"
        ? [
            {
              label: t("settings.computers.ssh.edit"),
              ariaLabel: rowActionLabel(t("settings.computers.ssh.edit"), name),
              disabled: sectionProps.busy,
              onSelect: () => ctx.editSsh(target),
            },
            {
              label: t("settings.computers.ssh.test.connection"),
              ariaLabel: rowActionLabel(t("settings.computers.ssh.test.connection"), name),
              disabled: sectionProps.busy,
              onSelect: () => void testSshConnection(sectionProps, target),
            },
          ]
        : []),
      ...(target.kind === "local" ||
      ((target.kind === "hosted" || target.kind === "ssh") && !target.space)
        ? [
            {
              label: t("settings.computers.rename"),
              ariaLabel: rowActionLabel(t("settings.computers.rename"), name),
              disabled: sectionProps.busy,
              onSelect: () => beginRename(target),
            },
          ]
        : []),
      ...((target.kind === "hosted" || target.kind === "ssh") &&
      !target.space &&
      target.sharing === "exclusive"
        ? [
            {
              label: t("settings.computers.share"),
              ariaLabel: rowActionLabel(t("settings.computers.share"), name),
              disabled: sectionProps.busy,
              onSelect: () => void updateComputerSharing(target, "shared"),
            },
          ]
        : []),
      ...(canMakeExclusive(target)
        ? [
            {
              label: t("settings.computers.makeExclusive"),
              ariaLabel: rowActionLabel(t("settings.computers.makeExclusive"), name),
              disabled: sectionProps.busy,
              onSelect: () => void updateComputerSharing(target, "exclusive"),
            },
          ]
        : []),
      ...(canWake(target)
        ? [
            {
              label: t("settings.computers.hosted.wake"),
              ariaLabel: rowActionLabel(t("settings.computers.hosted.wake"), name),
              disabled: sectionProps.busy,
              onSelect: () => void sectionProps.onWake(target.id),
            },
          ]
        : []),
      ...(canStop(target)
        ? [
            {
              label: t("settings.computers.hosted.stop"),
              ariaLabel: rowActionLabel(t("settings.computers.hosted.stop"), name),
              disabled: sectionProps.busy,
              onSelect: () => ctx.armDesktopStop(target.id),
            },
          ]
        : []),
      ...(resettable(target)
        ? [
            {
              label: t("bot.computer.reset"),
              ariaLabel: rowActionLabel(t("bot.computer.reset"), name),
              disabled: sectionProps.busy,
              onSelect: () => ctx.armReset(target.id),
            },
          ]
        : []),
    ];
  }

  // Opening the working directory is the desktop shell's own action on this
  // machine. A browser has no folder to open, and another machine's path is
  // not here; the shell also owns the pairing check.
  const canOpenWorkspace = (target: Computer) =>
    isThisComputer(target) && typeof bridge()?.openLocalWorkspace === "function";

  const updateStatus = () => shownComputer().update_status;
  const updateBlocked = () =>
    updateStatus() === "update_required" || updateStatus() === "space_outdated";
  // Another paired Local Computer may run the desktop app or the CLI on any
  // OS, and its record cannot tell which. Opening Neha is the plain path, and
  // the terminal commands stay folded away. Only a record that says it is
  // paired and owned earns a command; an update-blocked machine gets only its
  // update guidance.
  const showOfflineRecovery = () =>
    shownComputer().kind === "local" &&
    shownComputer().owner === sectionProps.account.id &&
    shownComputer().paired === true &&
    !shownComputer().online &&
    !isThisComputer(shownComputer()) &&
    !localSpaceOwn(shownComputer()) &&
    !updateBlocked() &&
    updateStatus() !== "updating";
  // An offline Hosted pairing on this machine can restart its daemon directly
  // from this page (or re-pair if the Space refused its credential).
  const canReconnectThisComputer = () =>
    isThisComputer(shownComputer()) &&
    shownComputer().owner === sectionProps.account.id &&
    !thisComputerOnline() &&
    !localSpacePage() &&
    pairingBridge() !== null &&
    !updateBlocked() &&
    updateStatus() !== "updating";
  const missingCapabilities = () => shownComputer().missing_capabilities ?? [];
  // Why an update state stops this Computer, in the reader's language.
  const updateReason = (): string | null => {
    const status = updateStatus();
    if (status === "update_required") return t("computer.update.reason.updateRequired");
    if (status === "space_outdated") return t("computer.update.reason.spaceOutdated");
    if (status === "updating") return t("computer.update.reason.updating");
    if (status === "update_available") return t("computer.update.reason.updateAvailable");
    return null;
  };
  // How this machine can receive the update. A recent Desktop build installs
  // an update started here automatically; an older build or a restricted
  // install folder needs the owner to choose Restart to Update locally.
  const updateGuidance = (): string | null => {
    const status = updateStatus();
    const parts: string[] = [];
    if (status === "update_required") {
      parts.push(t("computer.update.guidance.updateRequired"));
    } else if (status === "space_outdated") {
      parts.push(t("computer.update.guidance.spaceOutdated"));
    } else if (status === "updating") {
      parts.push(t("computer.update.guidance.updating"));
    }
    const capability = shownComputer().update_capability;
    if (capability?.kind === "desktop_app") {
      parts.push(
        t(
          isThisComputer(computer())
            ? "computer.update.section.desktopGuidance"
            : "computer.update.section.desktopElsewhere",
        ),
      );
    }
    return parts.length > 0 ? parts.join(" ") : null;
  };
  // The owner's update policy is a setting of the machine, so it stays on the
  // page before any update waits; the update itself shows while one does.
  const policyEditable = () =>
    canEditComputerUpdatePolicy(shownComputer(), sectionProps.account.id);
  // A legacy Desktop shell stops at Installing; the Space settles it as
  // handed off while restoring the Computer's normal state.
  const desktopHandedOff = () => computerUpdateHandedOff(shownComputer());
  const desktopAutoInstallShown = () => {
    const shown = shownComputer();
    return (
      shown.update_capability?.kind === "desktop_app" && shown.desktop_auto_install !== undefined
    );
  };
  const updateSectionVisible = () => {
    const shown = shownComputer();
    const result = updateFollow.result();
    const refusal = updateFollow.startFailed();
    const stage = shown.update_progress?.stage;
    return (
      updateReason() !== null ||
      policyEditable() ||
      desktopHandedOff() ||
      shown.desktop_auto_install !== undefined ||
      updateFollow.starting() === shown.id ||
      (result !== null && result.computer === shown.id) ||
      (refusal !== null && refusal.computer === shown.id) ||
      stage === "failed" ||
      stage === "rolled_back"
    );
  };
  function renderUpdateSection() {
    return (
      <Show when={updateSectionVisible()}>
        <section class="computer-policy computer-update" aria-labelledby="computer-update-title">
          <h3 class="computer-section__title" id="computer-update-title">
            {t("computer.update.section.title")}
          </h3>
          <Show when={updateReason()}>
            {(reason) => (
              <>
                <Show
                  when={updateBlocked() || updateStatus() === "updating"}
                  fallback={<p class="computer-policy__hint">{reason()}</p>}
                >
                  <Banner tone={updateStatus() === "updating" ? "info" : "warning"}>
                    {reason()}
                  </Banner>
                </Show>
                <Show when={missingCapabilities().length > 0}>
                  <p class="computer-policy__hint">
                    {t("computer.update.section.availableMissingIntro")}
                  </p>
                  <ul class="computer-update__missing">
                    <For each={missingCapabilities()}>
                      {(feature) => (
                        <li data-missing-feature={feature}>
                          {missingCapabilityExplanation(feature)}
                        </li>
                      )}
                    </For>
                  </ul>
                </Show>
                <Show when={updateGuidance()}>
                  {(guidance) => <p class="computer-policy__hint">{guidance()}</p>}
                </Show>
              </>
            )}
          </Show>
          {/* The owner's one-click update sits beside the explanation, and
              keeps its result or Desktop handoff banner on screen until
              dismissed. */}
          <ComputerUpdateControls
            computer={shownComputer}
            accountId={sectionProps.account.id}
            follow={updateFollow}
          />
          <Show when={desktopAutoInstallShown()}>
            <p class="computer-policy__hint">
              {shownComputer().desktop_auto_install
                ? t("computer.update.section.desktopAutoInstallOn")
                : t("computer.update.section.desktopAutoInstallOff")}
            </p>
          </Show>
          <ComputerUpdatePolicyControl
            computer={shownComputer}
            accountId={sectionProps.account.id}
            follow={updateFollow}
            disabled={sectionProps.busy}
          />
        </section>
      </Show>
    );
  }

  // The Permissions group holds the controls that decide what a Bot may do on
  // this machine: the execution policy and the device's own permissions.
  const showsPermissions = () => computer().kind === "local" || computer().kind === "ssh";
  // A Hosted Computer's resolution only exists where it offers a Screen; a
  // process-local Hosted Computer keeps the group out of the page entirely.
  const showsScreen = () => computerOffersScreen(computer());

  return (
    <div class="computers-detail" data-computer={computer().id}>
      <Show when={!sectionProps.onHead}>
        <IconButton
          icon="chevron-left"
          label={t("settings.computers.backToComputers")}
          class="page__back settings__back"
          onClick={ctx.closeDetail}
        />
      </Show>

      <div class="computer-device__head">
        {/* The device owns its own menu; the dialog's Close stays where it
            always is, so a reader never trades one exit for the other. */}
        <Show when={menuItems(computer()).length > 0}>
          <div class="computer-device__actions">
            <ActionMenu
              label={t("notify.rowMenu", { name: displayName(computer()) })}
              disabled={sectionProps.busy || renaming() === computer().id}
              onTrigger={(element) => ctx.menuTriggers.set(computer().id, element)}
              items={menuItems(computer())}
            />
          </div>
        </Show>
        <span class="computer-device__icon" aria-hidden="true">
          <Icon name={computer().kind === "ssh" ? "server" : "monitor"} size="md" />
        </span>
        <div class="computer-device__id">
          <div class="computer-device__line">
            <h2
              class="row__name computer-device__name computers-detail__name"
              tabindex="-1"
              ref={(element) => ctx.setDetailName(element)}
            >
              {displayName(computer())}
            </h2>
            <Show when={isThisComputer(computer())}>
              <Badge>{t("settings.computers.thisComputer")}</Badge>
            </Show>
          </div>
          <p class="row__meta computer-device__meta">
            {kindOf(computer())} · {sharingOf(computer())} ·{" "}
            <span class={`computer-state is-${statusTone(shownComputer())}`}>
              <span class="computer-state__dot" aria-hidden="true" />
              {statusText(shownComputer())}
            </span>
          </p>
          <Show
            when={
              !sectionProps.isLocalDeployment && computer().kind === "hosted" && computeSupported()
            }
          >
            <p class="row__meta computer-device__meta">
              {computeRate() > 0
                ? t("settings.computers.compute.rate", {
                    rate: sectionProps.computersCapability.compute_billed_in_credits
                      ? formatCreditsHourlyRate(computeRate())
                      : formatHourlyRate(computeRate()),
                  })
                : t("settings.computers.compute.free")}
            </p>
          </Show>
          <Show
            when={
              !sectionProps.isLocalDeployment &&
              computer().kind === "hosted" &&
              computeSupported() &&
              sectionProps.computersCapability.compute_paused === true
            }
          >
            <p class="row__meta computer-device__meta">{t("settings.computers.compute.paused")}</p>
          </Show>
          <Show when={computeDrainingReason(computer())}>
            {(reason) => (
              <p class="row__meta computer-device__meta is-warning">
                {t("settings.computers.compute.draining", { reason: reason() })}
              </p>
            )}
          </Show>
          <Show when={computer().kind === "ssh"}>
            <p class="row__meta computer-device__meta mono">{sshAddress(computer())}</p>
          </Show>
          <Show
            when={
              canReconnectThisComputer() ||
              (isThisComputer(computer()) && connectFailed() && !thisComputerOnline())
            }
          >
            <div class="computer-device__connect">
              <Show when={canReconnectThisComputer()}>
                <Button
                  variant="soft"
                  size="sm"
                  disabled={sectionProps.busy || connecting()}
                  onClick={() =>
                    void reconnectThisComputer((id) => {
                      if (!ctx.revealComputer(id)) ctx.setPendingDetail(id);
                    })
                  }
                >
                  {connecting()
                    ? t("settings.computers.connect.working")
                    : t("settings.computers.reconnect.action")}
                </Button>
              </Show>
              <Show when={canReconnectThisComputer() && connecting()}>
                <span class="field__hint" role="status">
                  {t("settings.computers.connect.confirming")}
                </span>
              </Show>
              <Show when={connectFailed() && !thisComputerOnline()}>
                <span class="field__error" role="alert">
                  {t("settings.computers.connect.failed")}
                </span>
              </Show>
            </div>
          </Show>
        </div>
      </div>

      {renderRenameEditor(computer)}

      {renderUpdateSection()}

      <Show when={showOfflineRecovery()}>
        <ComputerRecoverySection name={displayName(computer())} />
      </Show>

      <Show when={computer().kind === "ssh"}>
        <SshUpgradeSection
          computer={computer}
          busy={sectionProps.busy}
          onStart={sectionProps.onStartSshUpgrade}
          onStatus={sectionProps.onSshUpgradeStatus}
          onNote={sectionProps.onNote}
          onUpgraded={(id) => {
            // The new Local Computer may be listed already; otherwise the
            // refreshed list opens its page as soon as it lands.
            if (!ctx.revealComputer(id)) ctx.setPendingDetail(id);
          }}
        />
      </Show>

      <ComputerBotsSection ctx={ctx} computer={computer} />

      <Show when={computer().kind !== "ssh" ? sectionProps.commands : undefined} keyed>
        {(commands) => <ComputerProcessesSection computer={computer()} commands={commands} />}
      </Show>

      <Show when={showsPermissions()}>
        <section class="computer-group" aria-labelledby="computer-permissions-title">
          <h3 class="computer-section__title" id="computer-permissions-title">
            {t("settings.computers.permissions.title")}
          </h3>
          <div class="computer-group__body">
            <ComputerPolicySection
              computer={computer()}
              computerName={displayName(computer())}
              busy={sectionProps.busy}
              runtime={detailState.runtime}
              onSetExecutionPolicy={sectionProps.onSetExecutionPolicy}
              onNote={sectionProps.onNote}
            />
            <Show when={computer().kind === "local"}>
              <ComputerPermissionSection
                computer={computer()}
                openDevice={openDevice}
                onToggleDevice={toggleDevice}
                selectedId={selectedComputer}
                permission={detailState.permission}
                localAppControlEnabled={sectionProps.localAppControlEnabled}
                onRequestPermission={sectionProps.onRequestPermission}
                onSetAppForegroundPolicy={sectionProps.onSetAppForegroundPolicy}
                onRevokeAppGrant={sectionProps.onRevokeAppGrant}
              />
            </Show>
          </div>
        </section>
      </Show>

      <Show when={showsScreen()}>
        <section class="computer-group" aria-labelledby="computer-screen-title">
          <div class="computer-group__body">
            <ComputerScreenSection
              computer={computer()}
              busy={sectionProps.busy}
              runtime={detailState.runtime}
              onSetScreenGeometry={sectionProps.onSetScreenGeometry}
              onNote={sectionProps.onNote}
            />
          </div>
        </section>
      </Show>

      <ComputerInfoSection
        computer={computer()}
        accountId={sectionProps.account.id}
        busy={sectionProps.busy}
        computeSupported={computeSupported()}
        hasWorkspace={computer().kind === "local" && computer().owner === sectionProps.account.id}
        workspace={
          computer().kind === "local" && computer().owner === sectionProps.account.id ? (
            <ComputerWorkspaceSection
              computer={computer()}
              busy={sectionProps.busy}
              accountId={sectionProps.account.id}
              computers={sectionProps.computers}
              canOpenWorkspace={canOpenWorkspace(computer())}
              selectedId={selectedComputer}
              workspace={detailState.workspace}
              onSetWorkspace={sectionProps.onSetWorkspace}
              onNote={sectionProps.onNote}
            />
          ) : undefined
        }
        onSetBackgroundLimit={sectionProps.onSetBackgroundLimit}
        onGetMcpConfig={sectionProps.onGetMcpConfig}
        onSetMcpConfig={sectionProps.onSetMcpConfig}
        onTestMcp={sectionProps.onTestMcp}
      />

      {renderConfirmations(computer)}

      {renderRemoval(computer)}
    </div>
  );
}
