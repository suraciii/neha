import { createEffect, createMemo, createSignal, onCleanup, Show } from "solid-js";
import type {
  Computer,
  ComputerSshCreate,
  ComputerSshProbe,
  ComputerSshUpdate,
  SshAuthInput,
  SshAuthKind,
  SshProbeResult,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import type { createComputersSectionState } from "./sectionState";

// The Space refuses an SSH Computer past this per-User limit (enforced by
// neha-space computer commands). The Computer capability counts Hosted
// Computers only, so the form states the number the command enforces.
const SSH_COMPUTER_LIMIT = 20;

export type SshSectionState = ReturnType<typeof createComputersSectionState>;

// The row opens the same form the disclosure uses, prefilled from the Computer
// it changes. Host and port stay recorded until the User saves, so the form can
// tell whether the host key needs confirming again.
export function beginSshEdit(state: SshSectionState, computer: Computer): void {
  const settings = computer.ssh ?? null;
  state.setSshOpen(true);
  state.setSshEditing(computer.id);
  state.setSshName(computer.name);
  state.setSshHost(settings?.host ?? "");
  state.setSshPort(String(settings?.port ?? 22));
  state.setSshUsername(settings?.username ?? "");
  state.setSshAuthKind(settings?.auth_kind ?? "private_key");
  state.setSshPrivateKey("");
  state.setSshPassphrase("");
  state.setSshPassword("");
  state.setSshWorkspace(computer.workspace);
  state.setSshSharing(computer.sharing);
  state.setSshReadOnly(settings?.read_only ?? false);
  state.setSshProbe(null);
  state.setSshFingerprintConfirmed(false);
  state.setSshTested(false);
  state.setSshError(null);
}

// A saved or cancelled edit leaves the disclosure folded, and the next open is
// a fresh add rather than the settings of the Computer just handled.
export function resetSshForm(state: SshSectionState): void {
  state.setSshOpen(false);
  state.setSshEditing(null);
  state.setSshName("");
  state.setSshHost("");
  state.setSshPort("22");
  state.setSshUsername("");
  state.setSshAuthKind("private_key");
  state.setSshPrivateKey("");
  state.setSshPassphrase("");
  state.setSshPassword("");
  state.setSshWorkspace("");
  state.setSshSharing("exclusive");
  state.setSshReadOnly(false);
  state.setSshProbe(null);
  state.setSshFingerprintConfirmed(false);
  state.setSshTested(false);
  state.setSshError(null);
}

// The host key must be confirmed again when no Computer is being edited yet or
// the recorded host or port changed. A credential test still needs the recorded
// fingerprint when only the account or credential changes.
function soleAuthMethod(methods: string[]): SshAuthKind | null {
  const key = methods.includes("publickey");
  const password = methods.includes("password");
  if (key && !password) return "private_key";
  if (password && !key) return "password";
  return null;
}

export interface SshComputerFormProps {
  state: SshSectionState;
  computers: Computer[];
  busy: boolean;
  onProbe: (input: ComputerSshProbe) => Promise<SshProbeResult | null>;
  onCreate: (input: ComputerSshCreate) => Promise<boolean>;
  onUpdate: (input: ComputerSshUpdate) => Promise<boolean>;
  onNote: (note: MessageKey | null) => void;
  /** A Hosted Space that permits only public SSH endpoints. */
  publicHostsOnly?: boolean;
}

/**
 * Connects a machine over SSH: check the host, confirm its fingerprint, sign in
 * and test the credential, then add the Computer. The same form edits one that
 * is already listed; a change of host or port confirms the new key again.
 */
export default function SshComputerForm(props: SshComputerFormProps) {
  const {
    sshOpen,
    setSshOpen,
    sshEditing,
    sshName,
    setSshName,
    sshHost,
    setSshHost,
    sshPort,
    setSshPort,
    sshUsername,
    setSshUsername,
    sshAuthKind,
    setSshAuthKind,
    sshPrivateKey,
    setSshPrivateKey,
    sshPassphrase,
    setSshPassphrase,
    sshPassword,
    setSshPassword,
    sshWorkspace,
    setSshWorkspace,
    sshSharing,
    setSshSharing,
    sshReadOnly,
    setSshReadOnly,
    sshProbe,
    setSshProbe,
    sshFingerprintConfirmed,
    setSshFingerprintConfirmed,
    sshTested,
    setSshTested,
    sshError,
    setSshError,
  } = props.state;

  const [checking, setChecking] = createSignal(false);
  const [testing, setTesting] = createSignal(false);
  const [saving, setSaving] = createSignal(false);
  // A field says what is wrong only after the User asked for something; while
  // they type, the same derived checks clear the line again.
  const [showErrors, setShowErrors] = createSignal(false);

  const editing = createMemo(() =>
    props.computers.find((computer) => computer.id === sshEditing()),
  );
  const recorded = () => editing()?.ssh ?? null;
  const port = () => {
    const text = sshPort().trim();
    return /^\d+$/.test(text) ? Number(text) : Number.NaN;
  };
  const portValid = () => Number.isInteger(port()) && port() >= 1 && port() <= 65_535;
  const hostChanged = () => {
    const known = recorded();
    return known === null || known.host !== sshHost().trim();
  };
  const portChanged = () => {
    const known = recorded();
    return known === null || known.port !== port();
  };
  const confirmationNeeded = () => sshEditing() === null || hostChanged() || portChanged();
  // The fingerprint the User trusts: the one this form just read, or the one
  // the edited Computer recorded when its host and port did not change.
  const fingerprint = () =>
    sshProbe()?.host_key_fingerprint ?? recorded()?.host_key_fingerprint ?? "";
  const fingerprintShown = () =>
    confirmationNeeded() && sshProbe()?.reachable === true && fingerprint() !== "";
  const trusted = () =>
    !confirmationNeeded() ||
    (sshProbe()?.reachable === true && fingerprint() !== "" && sshFingerprintConfirmed());

  const credentialProvided = () =>
    sshAuthKind() === "private_key" ? sshPrivateKey().trim() !== "" : sshPassword() !== "";
  const credentialMissing = () => sshEditing() === null && !credentialProvided();
  // A stored credential is tested only against the endpoint it was sealed for.
  // Changing the host, port, or account requires a new credential first.
  const canUseStored = () =>
    sshEditing() !== null &&
    !credentialProvided() &&
    !hostChanged() &&
    !portChanged() &&
    recorded()?.username === sshUsername().trim();
  const credentialBlocked = () => sshEditing() !== null && !credentialProvided() && !canUseStored();
  const hostMissing = () => sshHost().trim() === "";
  const usernameMissing = () => sshUsername().trim() === "";
  const nameMissing = () => sshName().trim() === "";
  const workspaceInvalid = () => {
    const path = sshWorkspace().trim();
    return path !== "" && !path.startsWith("/");
  };
  const sshUsed = () => props.computers.filter((computer) => computer.kind === "ssh").length;
  const atLimit = () => sshUsed() >= SSH_COMPUTER_LIMIT;
  const pending = () => checking() || testing() || saving();
  // Bumped whenever an input the probe depends on changes, and once per probe.
  // An answer that arrives for an older generation describes a form that no
  // longer exists, so it is dropped instead of marking the current one tested.
  let probeGeneration = 0;
  // The draft outlives this component: switching Settings sections unmounts the
  // form but keeps the signals, so a disposed form must not write its answer
  // into the form the next mount shows.
  let disposed = false;
  onCleanup(() => {
    disposed = true;
  });
  // A reset, an edit switch, or a typed endpoint belongs to a new form, so any
  // probe still in flight belongs to the old one.
  createEffect(
    () => [sshEditing(), sshHost(), sshPort(), sshUsername()] as const,
    (current, previous) => {
      if (previous === undefined) return;
      if (current.every((value, index) => value === previous[index])) return;
      probeGeneration += 1;
    },
  );
  const canSubmit = () =>
    !props.busy &&
    !pending() &&
    !nameMissing() &&
    !hostMissing() &&
    !usernameMissing() &&
    portValid() &&
    !workspaceInvalid() &&
    !credentialMissing() &&
    trusted() &&
    !(credentialProvided() && !sshTested()) &&
    !(sshEditing() === null && atLimit());

  // Why the primary button is unavailable, in the order the form asks. A
  // disabled button with no reason is the one thing a first-time User cannot
  // solve on their own.
  const blockedReason = () => {
    if (sshEditing() === null && atLimit()) {
      return t("settings.computers.ssh.limit", {
        used: sshUsed(),
        limit: SSH_COMPUTER_LIMIT,
      });
    }
    if (nameMissing()) return t("settings.computers.ssh.error.name");
    if (hostMissing()) return t("settings.computers.ssh.error.host");
    if (!portValid()) return t("settings.computers.ssh.error.port");
    if (usernameMissing()) return t("settings.computers.ssh.error.username");
    if (workspaceInvalid()) return t("settings.computers.ssh.error.workspace");
    if (trusted() && credentialMissing()) {
      return t(
        sshAuthKind() === "private_key"
          ? "settings.computers.ssh.error.key"
          : "settings.computers.ssh.error.password",
      );
    }
    if (trusted() && credentialProvided() && !sshTested()) {
      return t("settings.computers.ssh.error.test");
    }
    return null;
  };

  // A changed host or port invalidates the key and the credential the User
  // already checked, so the next step starts over.
  function forgetEndpoint() {
    probeGeneration += 1;
    setSshProbe(null);
    setSshFingerprintConfirmed(false);
    setSshTested(false);
    setSshError(null);
    setSshPrivateKey("");
    setSshPassphrase("");
    setSshPassword("");
    setShowErrors(false);
  }

  function forgetTest() {
    probeGeneration += 1;
    setSshTested(false);
    setSshError(null);
  }

  function validate(stage: "host" | "signin"): boolean {
    setShowErrors(true);
    if (hostMissing() || !portValid() || usernameMissing()) return false;
    if (stage === "signin" && (credentialMissing() || workspaceInvalid())) return false;
    return true;
  }

  function authInput(): SshAuthInput {
    if (sshAuthKind() === "private_key") {
      const passphrase = sshPassphrase();
      return {
        private_key: {
          private_key: sshPrivateKey(),
          ...(passphrase === "" ? {} : { passphrase }),
        },
      };
    }
    return { password: { password: sshPassword() } };
  }

  async function checkHost() {
    if (props.busy || pending()) return;
    if (!validate("host")) return;
    const generation = ++probeGeneration;
    setSshError(null);
    setChecking(true);
    try {
      const result = await props.onProbe({
        host: sshHost().trim(),
        port: port(),
        username: sshUsername().trim(),
      });
      if (result === null || disposed || generation !== probeGeneration) return;
      setSshProbe(result);
      setSshFingerprintConfirmed(false);
      setSshTested(false);
      // The endpoint is valid now, so the next step opens without an error the
      // User has not caused.
      setShowErrors(false);
      setSshError(result.error ?? (result.reachable ? null : t("computer.state.sshUnreachable")));
      if (result.reachable && sshEditing() === null) {
        const preferred = soleAuthMethod(result.methods);
        if (preferred !== null) setSshAuthKind(preferred);
      }
    } finally {
      setChecking(false);
    }
  }

  async function testSignIn() {
    if (props.busy || pending()) return;
    if (!validate("signin") || !trusted()) return;
    // An edited Computer can test its stored credential while its endpoint is
    // unchanged; a new Computer or a changed endpoint still needs the secret.
    const stored = canUseStored();
    if (!stored && !credentialProvided()) return;
    const confirmed = fingerprint();
    if (confirmed === "") return;
    const generation = ++probeGeneration;
    setSshError(null);
    setTesting(true);
    try {
      const result = await props.onProbe({
        ...(stored ? { computer: sshEditing() ?? undefined } : { auth: authInput() }),
        host: sshHost().trim(),
        port: port(),
        username: sshUsername().trim(),
        host_key_fingerprint: confirmed,
      });
      if (result === null || disposed || generation !== probeGeneration) return;
      const reached = result.reachable && result.auth_ok && result.sftp_ok;
      setSshTested(reached);
      setSshError(reached ? null : (result.error ?? t("computer.state.sshUnreachable")));
      // Keep the host-key answer the User confirmed; a failed attempt must not
      // close the sign-in step they were working in.
      if (reached) {
        setSshProbe({
          ...result,
          host_key_fingerprint: result.host_key_fingerprint ?? confirmed,
        });
      }
    } finally {
      setTesting(false);
    }
  }

  function createInput(): ComputerSshCreate {
    return {
      name: sshName().trim(),
      host: sshHost().trim(),
      port: port(),
      username: sshUsername().trim(),
      auth: authInput(),
      host_key_fingerprint: fingerprint(),
      workspace: sshWorkspace().trim(),
      sharing: sshSharing(),
      read_only: sshReadOnly(),
    };
  }

  // An update names only what the User changed, so a name, folder, or sharing
  // edit never re-sends the stored credential. A new host or port carries the
  // fingerprint the form just confirmed.
  function updateInput(computer: string): ComputerSshUpdate {
    const known = editing();
    const changes: ComputerSshUpdate = { computer };
    const name = sshName().trim();
    if (known === undefined || known.name !== name) changes.name = name;
    const sharing = sshSharing();
    if (known === undefined || known.sharing !== sharing) changes.sharing = sharing;
    const workspace = sshWorkspace().trim();
    if (known === undefined || known.workspace !== workspace) changes.workspace = workspace;
    const readOnly = sshReadOnly();
    if (known === undefined || (known.ssh?.read_only ?? false) !== readOnly) {
      changes.read_only = readOnly;
    }
    const username = sshUsername().trim();
    if (known === undefined || (known.ssh?.username ?? "") !== username) {
      changes.username = username;
    }
    if (hostChanged() || portChanged()) {
      if (hostChanged()) changes.host = sshHost().trim();
      if (portChanged()) changes.port = port();
      if (fingerprint() !== "") changes.host_key_fingerprint = fingerprint();
    }
    if (credentialProvided()) changes.auth = authInput();
    return changes;
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (!canSubmit()) {
      setShowErrors(true);
      return;
    }
    props.onNote(null);
    setSaving(true);
    try {
      const editingId = sshEditing();
      if (editingId === null) {
        if (!(await props.onCreate(createInput()))) return;
        props.onNote("settings.computers.ssh.created");
      } else {
        if (!(await props.onUpdate(updateInput(editingId)))) return;
        props.onNote("settings.computers.ssh.updated");
      }
      resetSshForm(props.state);
    } finally {
      setSaving(false);
    }
  }

  return (
    <form
      class="panel__form"
      aria-busy={props.busy || pending() ? "true" : "false"}
      onSubmit={(event) => void submit(event)}
    >
      <button
        class="link-btn"
        type="button"
        aria-expanded={sshOpen() ? "true" : "false"}
        onClick={() => setSshOpen(!sshOpen())}
      >
        <Icon name={sshOpen() ? "chevron-up" : "chevron-down"} size="sm" />
        {t("settings.computers.ssh.title")}
      </button>
      <Show when={sshOpen()}>
        <p class="panel__note">{t("settings.computers.ssh.hint")}</p>
        <Show when={props.publicHostsOnly}>
          <p class="panel__note">{t("settings.computers.ssh.publicOnly")}</p>
        </Show>
        <div class="field-row">
          <label class="field">
            <span class="field__label">{t("settings.computers.create.name")}</span>
            <input
              class="input"
              disabled={pending()}
              name="ssh_name"
              maxlength={64}
              value={sshName()}
              onInput={(event) => setSshName(event.currentTarget.value)}
            />
          </label>
          <div class="field">
            <span class="field__label">{t("settings.computers.create.sharing")}</span>
            <SegmentedControl<Computer["sharing"]>
              label={t("settings.computers.create.sharing")}
              value={sshSharing()}
              items={[
                { value: "shared", label: t("computer.sharing.shared") },
                { value: "exclusive", label: t("computer.sharing.exclusive") },
              ]}
              disabled={props.busy || pending()}
              onChange={setSshSharing}
            />
          </div>
        </div>
        <div class="field-row">
          <label class="field">
            <span class="field__label">{t("settings.computers.ssh.host")}</span>
            <input
              class="input mono"
              disabled={pending()}
              name="ssh_host"
              autocomplete="off"
              spellcheck={false}
              value={sshHost()}
              aria-invalid={showErrors() && hostMissing() ? "true" : undefined}
              aria-describedby={showErrors() && hostMissing() ? "ssh-host-error" : undefined}
              onInput={(event) => {
                setSshHost(event.currentTarget.value);
                forgetEndpoint();
              }}
            />
            <Show when={showErrors() && hostMissing()}>
              <span class="field__error" id="ssh-host-error" role="alert">
                {t("settings.computers.ssh.error.host")}
              </span>
            </Show>
          </label>
          <label class="field">
            <span class="field__label">{t("settings.computers.ssh.port")}</span>
            <input
              class="input mono"
              disabled={pending()}
              name="ssh_port"
              inputmode="numeric"
              maxlength={5}
              value={sshPort()}
              aria-invalid={showErrors() && !portValid() ? "true" : undefined}
              aria-describedby={showErrors() && !portValid() ? "ssh-port-error" : undefined}
              onInput={(event) => {
                setSshPort(event.currentTarget.value);
                forgetEndpoint();
              }}
            />
            <Show when={showErrors() && !portValid()}>
              <span class="field__error" id="ssh-port-error" role="alert">
                {t("settings.computers.ssh.error.port")}
              </span>
            </Show>
          </label>
        </div>
        <label class="field">
          <span class="field__label">{t("settings.computers.ssh.username")}</span>
          <input
            class="input mono"
            disabled={pending()}
            name="ssh_username"
            autocomplete="off"
            spellcheck={false}
            value={sshUsername()}
            aria-invalid={showErrors() && usernameMissing() ? "true" : undefined}
            aria-describedby={showErrors() && usernameMissing() ? "ssh-username-error" : undefined}
            aria-required="true"
            onInput={(event) => {
              setSshUsername(event.currentTarget.value);
              forgetTest();
            }}
          />
          <Show when={showErrors() && usernameMissing()}>
            <span class="field__error" id="ssh-username-error" role="alert">
              {t("settings.computers.ssh.error.username")}
            </span>
          </Show>
        </label>

        <Show when={confirmationNeeded()}>
          <div class="panel__foot panel__foot--end">
            <button
              class={fingerprintShown() ? "btn btn--quiet" : "btn btn--primary"}
              type="button"
              disabled={props.busy || pending()}
              onClick={() => void checkHost()}
            >
              {checking()
                ? t("settings.computers.ssh.checking")
                : t("settings.computers.ssh.check")}
            </button>
          </div>
        </Show>

        <Show when={fingerprintShown()}>
          <div class="field">
            <span class="field__label">{t("settings.computers.ssh.fingerprint")}</span>
            <span class="mono">{fingerprint()}</span>
            <Show when={sshProbe()?.key_type}>
              {(keyType) => <span class="field__hint mono">{keyType()}</span>}
            </Show>
          </div>
          <Show when={(sshProbe()?.methods.length ?? 0) > 0}>
            <span class="field__hint">
              {t("settings.computers.ssh.methods", {
                methods: (sshProbe()?.methods ?? []).join(", "),
              })}
            </span>
          </Show>
          <span class="field__hint">{t("settings.computers.ssh.fingerprint.hint")}</span>
          <label class="check">
            <input
              type="checkbox"
              checked={sshFingerprintConfirmed()}
              onChange={(event) => {
                setSshFingerprintConfirmed(event.currentTarget.checked);
                if (!event.currentTarget.checked) setSshTested(false);
              }}
            />
            <span>{t("settings.computers.ssh.fingerprint.confirm")}</span>
          </label>
        </Show>

        <Show when={trusted()}>
          <div class="field">
            <span class="field__label">{t("settings.computers.ssh.auth")}</span>
            <SegmentedControl<SshAuthKind>
              label={t("settings.computers.ssh.auth")}
              value={sshAuthKind()}
              items={[
                { value: "private_key", label: t("settings.computers.ssh.auth.key") },
                { value: "password", label: t("settings.computers.ssh.auth.password") },
              ]}
              disabled={props.busy || pending()}
              onChange={(kind) => {
                setSshAuthKind(kind);
                forgetTest();
              }}
            />
          </div>
          <Show
            when={sshAuthKind() === "private_key"}
            fallback={
              <label class="field">
                <span class="field__label">{t("settings.computers.ssh.password")}</span>
                <input
                  class="input"
                  disabled={pending()}
                  name="ssh_password"
                  type="password"
                  autocomplete="off"
                  value={sshPassword()}
                  aria-invalid={showErrors() && credentialMissing() ? "true" : undefined}
                  aria-describedby={
                    showErrors() && credentialMissing() ? "ssh-password-error" : undefined
                  }
                  onInput={(event) => {
                    setSshPassword(event.currentTarget.value);
                    forgetTest();
                  }}
                />
                <Show when={showErrors() && credentialMissing()}>
                  <span class="field__error" id="ssh-password-error" role="alert">
                    {t("settings.computers.ssh.error.password")}
                  </span>
                </Show>
              </label>
            }
          >
            <label class="field" for="ssh-private-key">
              <span class="field__label">{t("settings.computers.ssh.key")}</span>
              <Textarea
                id="ssh-private-key"
                class="mono"
                disabled={pending()}
                name="ssh_private_key"
                rows={6}
                spellcheck={false}
                autocomplete="off"
                value={sshPrivateKey()}
                ariaInvalid={showErrors() && credentialMissing()}
                ariaDescribedBy={
                  showErrors() && credentialMissing() ? "ssh-key-error" : "ssh-key-hint"
                }
                ariaRequired={sshEditing() === null}
                onInput={(event) => {
                  setSshPrivateKey(event.currentTarget.value);
                  forgetTest();
                }}
              />
              <span class="field__hint" id="ssh-key-hint">
                {t("settings.computers.ssh.key.hint")}
              </span>
              <Show when={showErrors() && credentialMissing()}>
                <span class="field__error" id="ssh-key-error" role="alert">
                  {t("settings.computers.ssh.error.key")}
                </span>
              </Show>
            </label>
            <label class="field">
              <span class="field__label">{t("settings.computers.ssh.passphrase")}</span>
              <input
                class="input"
                disabled={pending()}
                name="ssh_passphrase"
                type="password"
                autocomplete="off"
                value={sshPassphrase()}
                onInput={(event) => {
                  setSshPassphrase(event.currentTarget.value);
                  forgetTest();
                }}
              />
            </label>
          </Show>

          <Show when={sshTested()}>
            <span class="field__hint" role="status">
              {t("settings.computers.ssh.reached")}
            </span>
            <Show when={sshProbe()?.default_cwd}>
              {(cwd) => <span class="field__hint mono">{cwd()}</span>}
            </Show>
          </Show>

          <label class="field">
            <span class="field__label">{t("settings.computers.ssh.workspace")}</span>
            <input
              class="input mono"
              disabled={pending()}
              name="ssh_workspace"
              autocomplete="off"
              spellcheck={false}
              value={sshWorkspace()}
              aria-invalid={showErrors() && workspaceInvalid() ? "true" : undefined}
              aria-describedby="ssh-workspace-hint"
              onInput={(event) => setSshWorkspace(event.currentTarget.value)}
            />
            <span
              class={showErrors() && workspaceInvalid() ? "field__error" : "field__hint"}
              id="ssh-workspace-hint"
              role={showErrors() && workspaceInvalid() ? "alert" : undefined}
            >
              {showErrors() && workspaceInvalid()
                ? t("settings.computers.ssh.error.workspace")
                : t("settings.computers.ssh.workspace.hint")}
            </span>
          </label>

          <label class="check">
            <input
              type="checkbox"
              checked={sshReadOnly()}
              disabled={pending()}
              onChange={(event) => setSshReadOnly(event.currentTarget.checked)}
            />
            <span>{t("settings.computers.ssh.readOnly")}</span>
          </label>
          <span class="field__hint">{t("settings.computers.ssh.readOnly.hint")}</span>

          <div class="panel__foot panel__foot--end">
            <Show when={sshEditing() !== null}>
              <button
                class="btn btn--quiet"
                type="button"
                disabled={saving()}
                onClick={() => resetSshForm(props.state)}
              >
                {t("common.cancel")}
              </button>
            </Show>
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.busy || pending() || credentialBlocked()}
              onClick={() => void testSignIn()}
            >
              {testing() ? t("settings.computers.ssh.testing") : t("settings.computers.ssh.test")}
            </button>
            <Show when={credentialBlocked()}>
              <span class="field__error" role="alert">
                {t("settings.computers.ssh.test.credentialRequired")}
              </span>
            </Show>
            <button class="btn btn--primary" type="submit" disabled={!canSubmit()}>
              {sshEditing() === null
                ? saving()
                  ? t("settings.computers.ssh.creating")
                  : t("settings.computers.ssh.create")
                : saving()
                  ? t("common.working")
                  : t("common.save")}
            </button>
          </div>
          <Show when={sshEditing() === null}>
            <span class="field__hint">
              {t("settings.computers.ssh.limit", {
                used: sshUsed(),
                limit: SSH_COMPUTER_LIMIT,
              })}
            </span>
          </Show>
        </Show>

        <Show when={blockedReason()}>
          {(reason) => <span class="field__hint">{reason()}</span>}
        </Show>

        <Show when={sshEditing() !== null && !trusted()}>
          <div class="panel__foot panel__foot--end">
            <button
              class="btn btn--quiet"
              type="button"
              disabled={saving()}
              onClick={() => resetSshForm(props.state)}
            >
              {t("common.cancel")}
            </button>
          </div>
        </Show>

        <Show when={sshError()}>
          {(message) => (
            <p class="field__error" role="alert">
              {message()}
            </p>
          )}
        </Show>
      </Show>
    </form>
  );
}
