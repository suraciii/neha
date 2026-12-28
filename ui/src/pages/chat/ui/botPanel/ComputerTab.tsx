import { type Accessor, createEffect, createSignal, For, Show, untrack } from "solid-js";
import {
  type Bot,
  type Commands,
  type Computer,
  computerOffersScreen,
  type LocalExecutionPolicy,
} from "@/shared/api";
import {
  localComputerId,
  openLocalWorkspaceOnThisComputer,
  spacePageBridge,
} from "@/shared/desktop";
import { type MessageKey, t } from "@/shared/i18n";
import {
  computerDisplayName,
  hostedWorkerState,
  hostedWorkerStateLabel,
  isCurrentComputer,
} from "@/shared/lib/computers";
import Button from "@/shared/ui/Button";
import Row from "@/shared/ui/DetailRow";
import { Field, Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SwitchRow from "@/shared/ui/SwitchRow";
import type { Draft } from "../../model/botPanel";
import {
  computerIsOwnMachine,
  computerKind,
  computerSharing,
  sshEndpoint,
  sshReadOnly,
  sshState,
  sshStateWithReason,
} from "../../model/computer";

interface ComputerTabProps {
  // BotPanel.computer: where the Bot works.
  computer: Accessor<Computer | null>;
  // BotPanel's Show callback: the Bot whose grants and full access are shown.
  bot: Accessor<Bot>;
  // BotPanel.commands: the transport that adds and removes Computer Grants.
  commands: Commands;
  // BotPanel.computers: the Computers this User may move the Bot to.
  computers: Accessor<Computer[]>;
  // BotPanel.isOwner: only the owner moves or configures the Bot.
  isOwner: Accessor<boolean>;
  // BotPanel.busy: a write is on its way to the Space.
  busy: Accessor<boolean>;
  // BotPanel draft().target: the Computer a move would send the Bot to.
  target: Accessor<string>;
  // BotPanel draft().armedMove: the move is waiting for confirmation.
  armedMove: Accessor<boolean>;
  // BotPanel draft().armedReset: the Workspace reset is waiting for confirmation.
  armedReset: Accessor<boolean>;
  // BotPanel draft().armedFull: the full-access risk is waiting for an answer.
  armedFull: Accessor<boolean>;
  // BotPanel draft().fullWanted: the switch's pending answer, or null for the record.
  fullWanted: Accessor<boolean | null>;
  // BotPanel draft().grant: the folder path being added.
  grant: Accessor<string>;
  // BotPanel draft().readGrant: the read-only folder path being added.
  readGrant: Accessor<string>;
  // BotPanel.patch: updates the one draft owned by the panel.
  patch: (write: Partial<Draft>) => void;
  // BotPanel.move: confirms and sends the selected Computer move.
  move: () => void | Promise<void>;
  // BotPanel.reset: confirms and resets a Hosted Workspace.
  reset: () => void | Promise<void>;
  // BotPanel.fullAccess: turns full access on or off.
  fullAccess: (on: boolean) => void | Promise<void>;
  // BotPanel.grant: adds the drafted folder.
  addGrant: () => void | Promise<void>;
  // BotPanel.readGrant: adds the drafted read-only folder.
  addReadGrant: () => void | Promise<void>;
  // BotPanelProps.onGrantRemove: revokes one folder.
  onGrantRemove: (path: string) => void | Promise<void>;
  // BotPanelProps.onReadGrantRemove: revokes one read-only folder.
  onReadGrantRemove: (path: string) => void | Promise<void>;
  // BotPanel.onOpenApprovals: opens Settings → Approvals from the policy row.
  onOpenApprovals?: () => void;
  // BotPanel.onOpenComputers: opens Settings → Computers Add flow when no other
  // Computer is paired yet.
  onOpenComputers?: () => void;
}

// The execution policy words Settings uses, so the panel and Settings agree.
const POLICY_LABELS: Record<LocalExecutionPolicy, MessageKey> = {
  allow: "settings.computers.policy.allow",
  ask_first: "settings.computers.policy.askFirst",
  ask_every: "settings.computers.policy.askEvery",
};

// A Hosted Computer works only in its own Workspace, so it takes no grant and
// no full access, and only its Workspace may be reset. An SSH Computer is a
// machine the User holds, so it takes a grant and Ask/Allow rules but neither a
// Workspace Reset nor full access. A missing Computer keeps the original
// hosted-by-default branch while the panel reads.
export function isHostedComputer(computer: Computer | null): boolean {
  return computer === null || computer.kind === "hosted";
}

// The Computer's kind in the reader's words, shared with the panel header.
export function computerKindLabel(computer: Computer | null): string {
  if (computer === null) return t("common.loading");
  return computerKind(computer);
}

// The other Computers this User owns, which is where a Bot may move. A move
// works between Local, Hosted, and SSH Computers in either direction, so the
// list names every one of them.
export function moveTargets(computer: Computer | null, computers: Computer[]): Computer[] {
  return computers.filter((known) => known.id !== computer?.id && isCurrentComputer(known));
}

export default function ComputerTab(props: ComputerTabProps) {
  const hosted = () => isHostedComputer(props.computer());
  const ssh = () => props.computer()?.kind === "ssh";
  // A Local Computer runs natively since channel 19; it advertises the legacy
  // full-access capability only for an un-updated Space. Folder Grants and
  // full access belong to an older fenced Local daemon, which declares its
  // sandbox; a native one follows its execution policy instead. An offline
  // machine has not shaken hands, so it declares nothing: only an explicit
  // `sandboxed === true` is the old fenced daemon.
  const nativeLocal = () =>
    props.computer()?.kind === "local" && props.computer()?.sandboxed !== true;
  const nativeGranted = (computer: Computer | null | undefined) =>
    computer?.kind === "local" && computer?.sandboxed !== true;
  // What this Computer's daemon allows. A Space that names no capability leaves
  // the control off: an unnamed capability is one the panel does not offer, so a
  // Windows Computer never opens a grant it would refuse.
  const legacyFenced = () =>
    props.computer()?.kind !== "local" || props.computer()?.sandboxed === true;
  const grantsOpen = () => (props.computer()?.supports_grants ?? false) === true && legacyFenced();
  const fullOpen = () =>
    (props.computer()?.supports_full_access ?? false) === true && legacyFenced();
  // The switch shows the Bot's own state, or what the User just asked for while
  // that write is on its way: a switch that snapped back would say the press did
  // nothing. The Space's answer puts it back on what the Space holds.
  const fullOn = () => props.fullWanted() ?? props.bot().full_access ?? false;
  const targets = () => moveTargets(props.computer(), props.computers());
  // The Computer Grants the Bot holds, as the Space answered them. A grant the
  // panel just added or removed shows at once, and the Space's own read
  // replaces that local answer as soon as it lands.
  const [addedGrants, setAddedGrants] = createSignal<string[]>([]);
  const [removedGrants, setRemovedGrants] = createSignal<string[]>([]);
  const [grantChoice, setGrantChoice] = createSignal("");
  const [grantPending, setGrantPending] = createSignal(false);
  const [grantError, setGrantError] = createSignal<string | null>(null);
  let fullAccessWrap: HTMLDivElement | undefined;
  const grantedIds = () => {
    const known = props.bot().granted_computers ?? [];
    return [
      ...known.filter((id) => !removedGrants().includes(id)),
      ...addedGrants().filter((id) => !known.includes(id)),
    ];
  };
  // The Bot whose grants the panel shows. Another Bot starts from its own
  // answer, so a grant guessed at on the last one never follows it.
  let shownBot = untrack(() => props.bot().id);
  // A read that carries a grant the panel guessed at settles the guess.
  createEffect(
    (): { id: string; known: string[] } => ({
      id: props.bot().id,
      known: props.bot().granted_computers ?? [],
    }),
    ({ id, known }: { id: string; known: string[] }) => {
      if (id !== shownBot) {
        shownBot = id;
        setAddedGrants([]);
        setRemovedGrants([]);
        setGrantChoice("");
        setGrantError(null);
        return;
      }
      setAddedGrants((added) => added.filter((entry) => !known.includes(entry)));
      setRemovedGrants((removed) => removed.filter((entry) => known.includes(entry)));
    },
  );
  const computerOf = (id: string) => props.computers().find((known) => known.id === id);
  const displayName = (computer: Computer | null) =>
    computer ? computerDisplayName(computer, props.computers()) : t("common.loading");
  const grantedRows = () => grantedIds().map((id) => ({ id, computer: computerOf(id) ?? null }));
  // The owner's Local and SSH Computers the Bot can take on beside its Home: a
  // Hosted Computer and the Home itself are never candidates, nor is one the
  // Bot already holds.
  const candidates = () =>
    props
      .computers()
      .filter(
        (known) =>
          computerIsOwnMachine(known) &&
          isCurrentComputer(known) &&
          known.id !== props.bot().computer &&
          !grantedIds().includes(known.id),
      );
  const accessOf = (id: string): Bot["computer_access"][string] =>
    props.bot().computer_access?.[id] ?? {
      full_access: false,
      grants: [],
      read_grants: [],
    };
  const grantBusy = () => props.busy() || grantPending();

  async function removeGrant(computer: string) {
    if (grantBusy()) return;
    setGrantError(null);
    setRemovedGrants((removed) => (removed.includes(computer) ? removed : [...removed, computer]));
    setGrantPending(true);
    try {
      await props.commands.command("computer_grant_remove", {
        computer,
        bot: props.bot().id,
      });
    } catch {
      setRemovedGrants((removed) => removed.filter((id) => id !== computer));
      setGrantError(t("botGrants.remove.failed"));
    } finally {
      setGrantPending(false);
    }
  }

  async function addGrant() {
    const computer = grantChoice();
    if (grantBusy() || !candidates().some((candidate) => candidate.id === computer)) return;
    setGrantError(null);
    setAddedGrants((added) => (added.includes(computer) ? added : [...added, computer]));
    setGrantPending(true);
    try {
      await props.commands.command("computer_grant_add", {
        computer,
        bot: props.bot().id,
      });
      setGrantChoice("");
    } catch {
      setAddedGrants((added) => added.filter((id) => id !== computer));
      setGrantError(t("botGrants.add.failed"));
    } finally {
      setGrantPending(false);
    }
  }

  const kindLabel = () => computerKindLabel(props.computer());
  // Only this machine's paired Local Computer has a folder the desktop shell
  // can open, and the shell names no path: it reads the saved Workspace and
  // validates the Bot's single folder name.
  const [folderPairedId, setFolderPairedId] = createSignal<string | null>(null);
  const [folderOpening, setFolderOpening] = createSignal(false);
  const [folderOpenError, setFolderOpenError] = createSignal<string | null>(null);
  let folderIdRead = 0;
  createEffect(
    () => {
      const computer = props.computer();
      return computer?.kind === "local" ? computer.id : null;
    },
    (id) => {
      const read = ++folderIdRead;
      setFolderPairedId(null);
      setFolderOpenError(null);
      if (id === null) return;
      void localComputerId(id)
        .then((answer) => {
          if (read !== folderIdRead) return;
          setFolderPairedId(typeof answer === "string" && answer === id ? answer : null);
        })
        .catch(() => {
          if (read === folderIdRead) setFolderPairedId(null);
        });
    },
  );
  createEffect(
    () => props.bot().id,
    () => {
      setFolderOpenError(null);
    },
  );
  // The folder this Bot works in on its Computer. A Local Computer joins its
  // Workspace root with the Bot's locked folder name, or the Bot's id for a
  // Bot that predates the folder name; a Hosted Computer names its own
  // Workspace and an SSH Computer its remote directory. Only the owner is told
  // the path: the Space clears it for anyone else.
  const workspacePath = () => {
    const computer = props.computer();
    if (computer === null) return "";
    if (computer.kind !== "local") return computer.working_dir;
    if (computer.working_dir === "") return "";
    const separator = computer.path_style === "windows" ? "\\" : "/";
    const base = computer.working_dir.replace(/[\\/]+$/, "");
    return `${base}${separator}${props.bot().working_dir ?? props.bot().id}`;
  };
  const workspaceLabel = () => {
    const kind = props.computer()?.kind;
    if (kind === "ssh") return t("bot.computer.remoteDir");
    if (kind === "local") return t("bot.computer.folder");
    return t("bot.computer.workspace");
  };
  const canOpenFolder = () =>
    props.isOwner() &&
    props.computer()?.kind === "local" &&
    typeof spacePageBridge()?.openLocalWorkspace === "function" &&
    folderPairedId() === props.computer()?.id;
  async function openFolder() {
    if (folderOpening()) return;
    const bot = props.bot();
    const computerId = props.computer()?.id ?? null;
    setFolderOpenError(null);
    setFolderOpening(true);
    const result = await openLocalWorkspaceOnThisComputer(bot.working_dir ?? bot.id);
    setFolderOpening(false);
    // A Bot or Computer switch while the shell worked must not put the old
    // row's refusal on the new one.
    if (props.bot().id !== bot.id || (props.computer()?.id ?? null) !== computerId) return;
    if (result.ok) return;
    // The shell's own sentence names the real cause, such as an unplugged
    // drive; only a refusal without one falls back to the generic hint.
    const reason = result.error?.trim() ?? "";
    setFolderOpenError(reason !== "" ? reason : t("bot.computer.openFolderFailed"));
  }
  const sharingLabel = () => {
    const computer = props.computer();
    return computer === null ? t("common.loading") : computerSharing(computer.sharing);
  };
  const hostedState = () => {
    const computer = props.computer();
    return hostedWorkerState(computer, computerOffersScreen(computer));
  };
  const statusLabel = () => {
    const computer = props.computer();
    if (computer === null) return t("common.loading");
    const listed = computerOf(computer.id);
    if (!isCurrentComputer(computer) || (listed !== undefined && !isCurrentComputer(listed))) {
      return t("settings.computers.status.notPaired");
    }
    const hosted = hostedState();
    if (hosted !== null) return hostedWorkerStateLabel(hosted);
    const sshWord = sshStateWithReason(computer);
    if (sshWord !== null) return sshWord;
    return computer.online ? t("chat.online") : t("chat.offline");
  };
  function targetName(): string {
    const target = targets().find((known) => known.id === props.target());
    return target ? displayName(target) : t("bot.computer.move.choose");
  }

  createEffect(
    () => ({
      staleMove: props.target() !== "" && !targets().some((known) => known.id === props.target()),
      staleGrant: grantChoice() !== "" && !candidates().some((known) => known.id === grantChoice()),
    }),
    ({ staleMove, staleGrant }) => {
      if (staleMove) props.patch({ target: "", armedMove: false });
      if (staleGrant) setGrantChoice("");
    },
  );

  return (
    <>
      <section class="bot-section" aria-label={t("bot.section.computer")}>
        <h2 class="bot-section__title">{t("bot.section.computer")}</h2>
        <div class="detail-list">
          <Row label={t("bot.computer.name")}>
            <span>{displayName(props.computer())}</span>
          </Row>
          <Row label={t("bot.computer.kind")}>
            <span>{kindLabel()}</span>
          </Row>
          <Row label={t("bot.computer.sharing")}>
            <span>{sharingLabel()}</span>
          </Row>
          <Show when={sshEndpoint(props.computer()) !== null}>
            <Row label={t("bot.computer.sshAddress")}>
              <span class="mono">{sshEndpoint(props.computer())}</span>
            </Row>
            <Row label={t("bot.computer.access")}>
              <span>{sshReadOnly(props.computer())}</span>
            </Row>
          </Show>
          <Row label={t("bot.computer.status")}>
            <span class={hostedState() === "failed" ? "state-text state-text--danger" : undefined}>
              {statusLabel()}
            </span>
          </Row>
          <Show when={workspacePath() !== ""}>
            <Row label={workspaceLabel()}>
              <span class="mono detail-row__path">{workspacePath()}</span>
              <Show when={canOpenFolder()}>
                <Button
                  variant="quiet"
                  size="sm"
                  disabled={folderOpening()}
                  onClick={() => void openFolder()}
                >
                  {t("bot.computer.openFolder")}
                </Button>
              </Show>
              <Show when={folderOpenError()}>
                {(message) => (
                  <span class="bot-section__note" role="status">
                    {message()}
                  </span>
                )}
              </Show>
            </Row>
          </Show>
          <Show when={props.computer()?.space}>
            <Row label={t("bot.computer.space")} class="detail-row--inline">
              <span class="detail-row__yes">
                <Icon name="check" size="sm" />
                {t("bot.computer.space.yes")}
              </span>
            </Row>
          </Show>
        </div>

        <Show when={hosted()}>
          <p class="bot-section__note">{t("bot.computer.hostedNote")}</p>
        </Show>
        <Show when={ssh()}>
          <p class="bot-section__note">
            {t(
              props.computer()?.ssh?.read_only === true
                ? "bot.computer.sshReadOnlyNote"
                : "bot.computer.sshNote",
            )}
          </p>
        </Show>

        {/* Only the owner moves the Bot or resets its Computer. */}
        <Show when={props.isOwner()}>
          <div class="detail-list">
            <Row label={t("bot.computer.move")} note={t("bot.computer.move.hint")}>
              <div class="field-row field-row--action">
                <Select
                  name="move_target"
                  ariaLabel={t("bot.computer.move.choose")}
                  disabled={props.busy() || targets().length === 0}
                  value={props.target()}
                  onChange={(event) =>
                    props.patch({ target: event.currentTarget.value, armedMove: false })
                  }
                >
                  <option value="">{t("bot.computer.move.choose")}</option>
                  <For each={targets()}>
                    {(target) => <option value={target.id}>{displayName(target)}</option>}
                  </For>
                </Select>
                <InlineConfirm
                  armed={props.armedMove()}
                  label={t("bot.computer.move")}
                  confirmLabel={t("bot.computer.move.action")}
                  hint={t("bot.computer.move.confirm", {
                    name: props.bot().name,
                    target: targetName(),
                  })}
                  tone="neutral"
                  disabled={props.busy() || props.target() === ""}
                  onArm={() => props.patch({ armedMove: true })}
                  onCancel={() => props.patch({ armedMove: false })}
                  onConfirm={async () => {
                    await props.move();
                  }}
                />
              </div>
              <Show when={targets().length === 0}>
                <span class="field__hint">{t("bot.computer.move.none")}</span>
                <Show when={props.onOpenComputers}>
                  <Button variant="link" size="sm" onClick={() => props.onOpenComputers?.()}>
                    {t(hosted() ? "bot.computer.addOwn" : "bots.new.computer.addAnother")}
                  </Button>
                </Show>
              </Show>
            </Row>
            <Show when={props.computer()?.kind === "hosted" && !props.computer()?.space}>
              <Row label={t("bot.computer.reset")} note={t("bot.computer.reset.hint")}>
                <InlineConfirm
                  armed={props.armedReset()}
                  label={t("bot.computer.reset")}
                  confirmLabel={t("bot.computer.reset")}
                  hint={t("bot.computer.reset.hint")}
                  tone="neutral"
                  disabled={props.busy()}
                  onArm={() => props.patch({ armedReset: true })}
                  onCancel={() => props.patch({ armedReset: false })}
                  onConfirm={async () => {
                    await props.reset();
                  }}
                />
              </Row>
            </Show>
          </div>
        </Show>
      </section>

      {/* The Computers a Computer Grant lets this Bot use beside its Home. A Bot
          with no grant keeps the panel it always had, so a single-Computer owner
          never meets an empty area. */}
      <Show when={props.isOwner() && (grantedIds().length > 0 || candidates().length > 0)}>
        <section class="bot-section" aria-label={t("botGrants.section")}>
          <h2 class="bot-section__title">{t("botGrants.section")}</h2>
          <p class="bot-section__note">{t("botGrants.note")}</p>
          <For each={grantedRows()}>
            {(granted) => {
              const access = () => accessOf(granted.id);
              const name = () => (granted.computer ? displayName(granted.computer) : granted.id);
              const online = () => granted.computer?.online === true;
              const kind = () =>
                granted.computer?.kind === "ssh" ? t("botGrants.ssh") : t("botGrants.local");
              const state = () => {
                if (granted.computer && !isCurrentComputer(granted.computer)) {
                  return t("settings.computers.status.notPaired");
                }
                return (
                  sshState(granted.computer) ?? (online() ? t("chat.online") : t("chat.offline"))
                );
              };
              return (
                <>
                  <div class="rows">
                    <div class="row">
                      <Icon name="monitor" size="sm" />
                      <span class="row__text">
                        <span class="row__name">{name()}</span>
                        <span class="row__meta">{`${kind()} · ${state()}`}</span>
                        <Show when={sshEndpoint(granted.computer) !== null}>
                          <span class="row__meta">
                            {sshEndpoint(granted.computer)} · {sshReadOnly(granted.computer)}
                          </span>
                        </Show>
                      </span>
                      <IconButton
                        icon="x"
                        tone="danger-hover"
                        label={t("botGrants.remove", { computer: name() })}
                        disabled={grantBusy()}
                        onClick={() => void removeGrant(granted.id)}
                      />
                    </div>
                  </div>
                  {/* An SSH Computer serves no folder grant and no full access:
                      the remote account's own rights answer for it. A native
                      Local Computer follows its execution policy, so the
                      legacy folder and full-access rows would misdescribe it. */}
                  <Show
                    when={granted.computer?.kind !== "ssh" && !nativeGranted(granted.computer)}
                    fallback={
                      <Show
                        when={granted.computer}
                        fallback={<p class="bot-section__note">{t("bot.access.machine")}</p>}
                      >
                        {(computer) => {
                          const policy = (): LocalExecutionPolicy =>
                            computer().kind === "ssh"
                              ? computer().execution_policy === "allow"
                                ? "allow"
                                : "ask_every"
                              : (computer().execution_policy ?? "ask_first");
                          return (
                            <p class="bot-section__note">
                              {nativeGranted(computer())
                                ? t("bot.access.native")
                                : t("bot.access.machine")}
                              {" · "}
                              {t(POLICY_LABELS[policy()])}
                            </p>
                          );
                        }}
                      </Show>
                    }
                  >
                    <div class="detail-list">
                      <Row label={t("bot.folders.readWrite")}>
                        <Show
                          when={access().grants.length > 0}
                          fallback={<span class="rows__empty">{t("botGrants.noExtra")}</span>}
                        >
                          <div class="rows">
                            <For each={access().grants}>
                              {(path) => (
                                <div class="row">
                                  <Icon name="folder" size="sm" />
                                  <span class="row__text mono">{path}</span>
                                </div>
                              )}
                            </For>
                          </div>
                        </Show>
                      </Row>
                      <Row label={t("bot.folders.readOnly")}>
                        <Show
                          when={access().read_grants.length > 0}
                          fallback={<span class="rows__empty">{t("botGrants.noExtra")}</span>}
                        >
                          <div class="rows">
                            <For each={access().read_grants}>
                              {(path) => (
                                <div class="row">
                                  <Icon name="folder" size="sm" />
                                  <span class="row__text mono">{path}</span>
                                </div>
                              )}
                            </For>
                          </div>
                        </Show>
                      </Row>
                      <Row label={t("bot.fullAccess.label")} class="detail-row--inline">
                        <span>
                          {access().full_access ? t("bot.fullAccess.on") : t("bot.fullAccess.off")}
                        </span>
                      </Row>
                    </div>
                  </Show>
                </>
              );
            }}
          </For>

          {/* Who may join: the owner's Local and SSH Computers that are neither
              the Bot's Home nor already granted. A Bot with no other candidate
              says so rather than offering an empty choice. */}
          <Show
            when={candidates().length > 0}
            fallback={<p class="bot-section__note">{t("botGrants.add.none")}</p>}
          >
            <form
              onSubmit={(event) => {
                event.preventDefault();
                void addGrant();
              }}
            >
              <Field label={t("botGrants.add")}>
                <div class="field-row">
                  <Select
                    name="grant_computer"
                    ariaLabel={t("botGrants.add.choose")}
                    value={grantChoice()}
                    disabled={grantBusy()}
                    onChange={(event) => setGrantChoice(event.currentTarget.value)}
                  >
                    <option value="">{t("botGrants.add.choose")}</option>
                    <For each={candidates()}>
                      {(candidate) => (
                        <option value={candidate.id}>{displayName(candidate)}</option>
                      )}
                    </For>
                  </Select>
                  <Button
                    variant="primary"
                    type="submit"
                    disabled={grantBusy() || grantChoice() === ""}
                  >
                    {t("botGrants.add.action")}
                  </Button>
                </div>
              </Field>
            </form>
          </Show>

          <Show when={grantError() !== null}>
            <p class="field__error" role="alert">
              {grantError()}
            </p>
          </Show>
        </section>
      </Show>

      {/* What the Bot may write is the owner's machine configuration:
          a User it is shared with never reads or changes it. */}
      <Show when={props.isOwner()}>
        <section class="bot-section" aria-label={t("bot.computer.what")}>
          <h2 class="bot-section__title">{t("bot.computer.what")}</h2>

          <Show
            when={!hosted() && !ssh() && !nativeLocal()}
            fallback={
              <Show
                when={nativeLocal()}
                fallback={
                  <p class="bot-section__note">
                    {ssh() ? t("bot.access.machine") : t("bot.fullAccess.hosted")}
                  </p>
                }
              >
                <div class="detail-list">
                  <Row
                    label={t("settings.computers.policy.title")}
                    note={t("settings.computers.policy.hint")}
                  >
                    <span>
                      {t(POLICY_LABELS[props.computer()?.execution_policy ?? "ask_first"])}
                    </span>
                    <Show when={props.onOpenApprovals}>
                      <Button variant="link" onClick={() => props.onOpenApprovals?.()}>
                        {t("bot.computer.approvals")}
                      </Button>
                    </Show>
                  </Row>
                </div>
              </Show>
            }
          >
            <div class="detail-list" ref={fullAccessWrap}>
              <Show when={fullOpen() || props.bot().full_access}>
                <SwitchRow
                  label={t("bot.fullAccess.label")}
                  note={t("bot.fullAccess.note")}
                  name="full_access"
                  checked={fullOn()}
                  status={
                    props.bot().full_access ? t("bot.fullAccess.on") : t("bot.fullAccess.off")
                  }
                  showStatus
                  disabled={props.busy()}
                  onChange={(checked) => {
                    // Turning it on asks first, and only where this
                    // Computer's daemon allows it. Turning it off never
                    // asks: what is on can always go off.
                    if (checked) {
                      if (fullOpen()) props.patch({ armedFull: true, fullWanted: true });
                    } else {
                      void props.fullAccess(false);
                    }
                  }}
                />
              </Show>
              <Show when={!fullOpen() && !props.bot().full_access}>
                <Row label={t("bot.fullAccess.label")}>
                  <span class="bot-section__note">{t("bot.access.machine")}</span>
                </Row>
              </Show>
            </div>

            <InlineConfirm
              armed={props.armedFull()}
              hiddenTrigger
              tone="danger"
              label={t("bot.fullAccess.label")}
              hint={t("bot.fullAccess.risk")}
              confirmLabel={t("bot.fullAccess.confirm")}
              disabled={props.busy()}
              fallback={() =>
                fullAccessWrap?.querySelector<HTMLElement>('input[name="full_access"]')
              }
              onArm={() => props.patch({ armedFull: true, fullWanted: true })}
              onCancel={() => props.patch({ armedFull: false, fullWanted: null })}
              onConfirm={async () => {
                await props.fullAccess(true);
              }}
            />

            <h3 class="bot-section__sub">{t("bot.folders.title")}</h3>
            <h4 class="bot-section__sub">{t("bot.folders.readWrite")}</h4>
            <Show
              when={props.bot().grants.length > 0}
              fallback={<p class="rows__empty">{t("bot.folders.empty")}</p>}
            >
              <div class="rows">
                <For each={props.bot().grants}>
                  {(path) => (
                    <div class="row">
                      <Icon name="folder" size="sm" />
                      <span class="row__text mono">{path}</span>
                      <IconButton
                        icon="x"
                        tone="danger-hover"
                        label={t("bot.folders.remove", { path })}
                        disabled={props.busy()}
                        onClick={() => void props.onGrantRemove(path)}
                      />
                    </div>
                  )}
                </For>
              </div>
            </Show>
            <Show
              when={grantsOpen()}
              fallback={<p class="bot-section__note">{t("bot.access.machine")}</p>}
            >
              <form
                onSubmit={(event) => {
                  event.preventDefault();
                  void props.addGrant();
                }}
              >
                <Field label={t("bot.folders.add")} hint={t("bot.folders.hint")}>
                  <div class="field-row">
                    <Input
                      class="mono"
                      name="grant_path"
                      ariaLabel={t("bot.folders.add")}
                      placeholder={t("bot.folders.placeholder")}
                      value={props.grant()}
                      onInput={(event) => props.patch({ grant: event.currentTarget.value })}
                    />
                    <Button
                      variant="primary"
                      type="submit"
                      disabled={props.busy() || props.grant().trim() === ""}
                    >
                      {props.busy() ? t("bot.folders.adding") : t("common.add")}
                    </Button>
                  </div>
                </Field>
              </form>
            </Show>

            {/* A read-only grant lets the Bot read and list the folder without
                changing it. Its list and add form sit apart from the
                read-write one so the two access levels cannot be confused. */}
            <h4 class="bot-section__sub">{t("bot.folders.readOnly")}</h4>
            <Show
              when={(props.bot().read_grants?.length ?? 0) > 0}
              fallback={<p class="rows__empty">{t("bot.folders.readOnlyEmpty")}</p>}
            >
              <div class="rows">
                <For each={props.bot().read_grants}>
                  {(path) => (
                    <div class="row">
                      <Icon name="folder" size="sm" />
                      <span class="row__text mono">{path}</span>
                      <IconButton
                        icon="x"
                        tone="danger-hover"
                        label={t("bot.folders.removeRead", { path })}
                        disabled={props.busy()}
                        onClick={() => void props.onReadGrantRemove(path)}
                      />
                    </div>
                  )}
                </For>
              </div>
            </Show>
            <Show when={grantsOpen()}>
              <form
                onSubmit={(event) => {
                  event.preventDefault();
                  void props.addReadGrant();
                }}
              >
                <Field label={t("bot.folders.addRead")} hint={t("bot.folders.readHint")}>
                  <div class="field-row">
                    <Input
                      class="mono"
                      name="read_grant_path"
                      ariaLabel={t("bot.folders.addRead")}
                      placeholder={t("bot.folders.placeholder")}
                      value={props.readGrant()}
                      onInput={(event) => props.patch({ readGrant: event.currentTarget.value })}
                    />
                    <Button
                      variant="primary"
                      type="submit"
                      disabled={props.busy() || props.readGrant().trim() === ""}
                    >
                      {props.busy() ? t("bot.folders.adding") : t("common.add")}
                    </Button>
                  </div>
                </Field>
              </form>
            </Show>
          </Show>
        </section>
      </Show>
    </>
  );
}
