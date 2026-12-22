// One Computer's detail page: its identity and state, rename editor, Bots,
// runtime, workspace, permissions, details, and the confirmations that stop,
// reset, or remove it. The section owns which Computer is open and the page
// navigation; this view owns the page's drafts, menu, and focus handbacks.
import { createSignal, For, Show } from "solid-js";
import type { Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { missingCapabilityExplanation } from "@/shared/lib/computers";
import { computeDrainingReason, formatHourlyRate } from "@/shared/lib/usage";
import ActionMenu from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
import ComputerBotsSection from "./ComputerBotsSection";
import ComputerInfoSection from "./ComputerInfoSection";
import ComputerPermissionSection from "./ComputerPermissionSection";
import ComputerRuntimeSection from "./ComputerRuntimeSection";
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
  const [screenGeometryDraft, setScreenGeometryDraft] = createSignal<ScreenGeometryDraft | null>(
    null,
  );
  const [openDevice, setOpenDevice] = createSignal<string | null>(null);
  let renameInputElement: HTMLInputElement | undefined;
  let renameFormElement: HTMLFieldSetElement | undefined;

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
      screenGeometryDraft,
      setScreenGeometryDraft,
    },
  };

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
    if (saved) {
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
      setArmedReset(null);
      sectionProps.onNote("settings.computers.reset.done");
    }
  }

  async function deleteDesktop(target: string) {
    if (sectionProps.busy) return;
    sectionProps.onNote(null);
    if (await sectionProps.onDelete(target)) {
      setArmedDesktopDelete(null);
      sectionProps.onNote("settings.computers.desktop.delete.done");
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
    if (await sectionProps.onStop(target)) setArmedDesktopStop(null);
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
            label={t("settings.computers.desktop.stop")}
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

  // The pair's Next step, shared by the add form and an offline Local
  // Computer's detail page. The commands stay code literals, never catalog
  // copy, so the same words reach every locale.
  function onlineCommands(before: string) {
    return (
      <>
        {before} <code class="mono">neha computer service install</code>{" "}
        {t("settings.computers.pair.next.linux")} <code class="mono">neha computer run</code>{" "}
        {t("settings.computers.pair.next.after")}
      </>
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
              label: t("settings.computers.desktop.wake"),
              ariaLabel: rowActionLabel(t("settings.computers.desktop.wake"), name),
              disabled: sectionProps.busy,
              onSelect: () => void sectionProps.onWake(target.id),
            },
          ]
        : []),
      ...(canStop(target)
        ? [
            {
              label: t("settings.computers.desktop.stop"),
              ariaLabel: rowActionLabel(t("settings.computers.desktop.stop"), name),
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

  const updateStatus = () => computer().update_status;
  const updateBlocked = () =>
    updateStatus() === "update_required" || updateStatus() === "space_outdated";
  const missingCapabilities = () => computer().missing_capabilities ?? [];
  // Why an update state stops this Computer, in the reader's language.
  const updateReason = (): string | null => {
    const status = updateStatus();
    if (status === "update_required") return t("computer.update.reason.updateRequired");
    if (status === "space_outdated") return t("computer.update.reason.spaceOutdated");
    if (status === "updating") return t("computer.update.reason.updating");
    if (status === "update_available") return t("computer.update.reason.updateAvailable");
    return null;
  };
  // How this machine can receive the update. The Desktop app owns its own
  // update check; a Space page has no bridge to call it, so a Desktop-managed
  // machine names the menu where the User checks instead of inventing a
  // control that cannot work from this page.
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
    const capability = computer().update_capability;
    if (capability?.kind === "desktop_app") {
      parts.push(
        t(
          isThisComputer(computer())
            ? "computer.update.section.desktopGuidance"
            : "computer.update.section.desktopElsewhere",
        ),
      );
    } else if (capability?.kind === "manual_only") {
      parts.push(t("computer.update.section.manualGuidance"));
    }
    return parts.length > 0 ? parts.join(" ") : null;
  };
  function renderUpdateSection() {
    return (
      <Show when={updateReason()}>
        {(reason) => (
          <section class="computer-policy computer-update" aria-labelledby="computer-update-title">
            <h3 class="computer-bots__title" id="computer-update-title">
              {t("computer.update.section.title")}
            </h3>
            <Show
              when={updateBlocked() || updateStatus() === "updating"}
              fallback={<p class="computer-policy__hint">{reason()}</p>}
            >
              <Banner tone={updateStatus() === "updating" ? "info" : "warning"}>{reason()}</Banner>
            </Show>
            <Show when={missingCapabilities().length > 0}>
              <p class="computer-policy__hint">
                {t("computer.update.section.availableMissingIntro")}
              </p>
              <ul class="computer-update__missing">
                <For each={missingCapabilities()}>
                  {(feature) => (
                    <li data-missing-feature={feature}>{missingCapabilityExplanation(feature)}</li>
                  )}
                </For>
              </ul>
            </Show>
            <Show when={updateGuidance()}>
              {(guidance) => <p class="computer-policy__hint">{guidance()}</p>}
            </Show>
          </section>
        )}
      </Show>
    );
  }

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
        <span class="computer-device__icon" aria-hidden="true">
          <Icon name={computer().kind === "ssh" ? "server" : "monitor"} size="lg" />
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
            <span class={`computer-state is-${statusTone(computer())}`}>
              <span class="computer-state__dot" aria-hidden="true" />
              {statusText(computer())}
            </span>
            <Show when={isThisComputer(computer())}>
              <Badge>{t("settings.computers.thisComputer")}</Badge>
            </Show>
          </div>
          <Show
            when={
              computer().kind === "local" &&
              !computer().online &&
              !localSpaceOwn(computer()) &&
              !isThisComputer(computer()) &&
              !updateBlocked()
            }
          >
            <p class="row__meta computer-device__meta">
              {onlineCommands(t("settings.computers.detail.offline.before"))}
            </p>
          </Show>
          <p class="row__meta computer-device__meta">
            {kindOf(computer())} · {sharingOf(computer())}
          </p>
          <Show
            when={
              !sectionProps.isLocalDeployment && computer().kind === "hosted" && computeSupported()
            }
          >
            <p class="row__meta computer-device__meta">
              {computeRate() > 0
                ? t("settings.computers.compute.rate", {
                    rate: formatHourlyRate(computeRate()),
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
          <Show when={isThisComputer(computer()) && connectFailed() && !thisComputerOnline()}>
            <div class="computer-device__connect">
              <span class="field__error" role="alert">
                {t("settings.computers.connect.failed")}
              </span>
            </div>
          </Show>
        </div>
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
      </div>

      {renderRenameEditor(computer)}

      {renderUpdateSection()}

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

      <ComputerRuntimeSection
        computer={computer()}
        busy={sectionProps.busy}
        runtime={detailState.runtime}
        onSetScreenGeometry={sectionProps.onSetScreenGeometry}
        onSetExecutionPolicy={sectionProps.onSetExecutionPolicy}
        onNote={sectionProps.onNote}
      />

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

      <ComputerPermissionSection
        computer={computer()}
        openDevice={openDevice}
        onToggleDevice={toggleDevice}
        selectedId={selectedComputer}
        permission={detailState.permission}
        localAppControlEnabled={sectionProps.localAppControlEnabled}
        onRequestPermission={sectionProps.onRequestPermission}
      />

      <ComputerInfoSection
        computer={computer()}
        accountId={sectionProps.account.id}
        busy={sectionProps.busy}
        computeSupported={ctx.model.computeSupported()}
        onGetMcpConfig={sectionProps.onGetMcpConfig}
        onSetMcpConfig={sectionProps.onSetMcpConfig}
      />

      {renderConfirmations(computer)}

      {renderRemoval(computer)}
    </div>
  );
}
