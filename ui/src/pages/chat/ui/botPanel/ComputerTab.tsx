import { type Accessor, createEffect, createSignal, For, Show, untrack } from "solid-js";
import { type Bot, type Commands, type Computer, computerOffersScreen } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { hostedWorkerState, hostedWorkerStateLabel } from "@/shared/lib/computerState";
import CheckRow from "@/shared/ui/CheckRow";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { type Draft, targetLabel } from "../../model/botPanel";
import {
  computerIsOwnMachine,
  computerKind,
  computerSharing,
  sshEndpoint,
  sshReadOnly,
  sshState,
  sshStateWithReason,
} from "../../model/computer";
import Row from "./Row";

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
}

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
  return computers.filter((known) => known.id !== computer?.id);
}

// One coding-agent CLI login the owner may bridge. The names are symbolic: the
// Computer reads its own login file, so the panel never shows a host path.
type CliBridge = "codex" | "pi" | "claude-code";

const CLI_BRIDGES: { id: CliBridge; label: MessageKey; hint: MessageKey }[] = [
  { id: "codex", label: "bot.bridges.codex", hint: "bot.bridges.codex.hint" },
  { id: "pi", label: "bot.bridges.pi", hint: "bot.bridges.pi.hint" },
  { id: "claude-code", label: "bot.bridges.claude", hint: "bot.bridges.claude.hint" },
];

function sameBridges(left: string[], right: string[]): boolean {
  return left.length === right.length && left.every((bridge) => right.includes(bridge));
}

function CliBridgesSection(props: {
  bot: () => Bot;
  computer: () => Computer | null;
  computerId: () => string;
  isHome: () => boolean;
  busy: () => boolean;
  commands: Commands;
}) {
  // A daemon that cannot stage a login says so instead of offering a switch it
  // would drop; the greeting is the authority for this capability.
  const bridgesOpen = () => (props.computer()?.supports_cli_bridges ?? false) === true;
  const bridgesOf = (): CliBridge[] => {
    const access = props.bot().computer_access?.[props.computerId()];
    return (access?.cli_bridges ?? []) as CliBridge[];
  };
  // The switch shows what the owner just asked for until the Space's answer
  // names it, so a press never looks ignored while the write is on its way.
  const [bridgeWanted, setBridgeWanted] = createSignal<CliBridge[] | null>(null);
  const [bridgePending, setBridgePending] = createSignal(false);
  const [bridgeError, setBridgeError] = createSignal<string | null>(null);
  const bridgesShown = () => bridgeWanted() ?? bridgesOf();
  createEffect(
    () => `${props.bot().id}\u0000${props.computerId()}`,
    () => {
      setBridgeWanted(null);
      setBridgeError(null);
    },
  );
  createEffect(
    () => ({ wanted: bridgeWanted(), record: bridgesOf() }),
    ({ wanted, record }) => {
      if (wanted && sameBridges(wanted, record)) setBridgeWanted(null);
    },
  );
  async function setBridge(bridge: CliBridge, on: boolean) {
    if (props.busy() || bridgePending()) return;
    const botId = props.bot().id;
    const targetComputer = props.computerId();
    const home = props.isHome();
    const current = bridgesShown();
    const next: CliBridge[] = on
      ? [...new Set([...current, bridge])]
      : current.filter((known) => known !== bridge);
    next.sort();
    setBridgeError(null);
    setBridgeWanted(next);
    setBridgePending(true);
    try {
      await props.commands.command("bot_update", {
        bot: botId,
        ...(home ? {} : { computer: targetComputer }),
        cli_bridges: next,
      });
    } catch {
      if (props.bot().id === botId && props.computerId() === targetComputer) {
        setBridgeWanted(null);
        setBridgeError(t("bot.bridges.failed"));
      }
    } finally {
      setBridgePending(false);
    }
  }

  return (
    <>
      {/* A CLI login bridge lets the Bot drive a coding agent the owner
          already signed in to on this Computer. Only the one auth file
          is copied for one command; the login folder stays closed. */}
      <h3 class="bot-section__sub">{t("bot.bridges.section")}</h3>
      <Show
        when={bridgesOpen()}
        fallback={
          <>
            <p class="bot-section__note">
              {props.computer()?.online === true
                ? t("bot.bridges.unsupported")
                : t("bot.bridges.offline")}
            </p>
            {/* A stored bridge stays revocable while the daemon's bridge
                support is unknown: adding one waits for the update, but
                turning one off never does. */}
            <Show when={bridgesShown().length > 0}>
              <p class="bot-section__note">{t("bot.bridges.revokeHint")}</p>
              <div class="rows">
                <For each={CLI_BRIDGES.filter((bridge) => bridgesShown().includes(bridge.id))}>
                  {(bridge) => (
                    <div class="row">
                      <span class="row__text">
                        <span class="row__name">{t(bridge.label)}</span>
                      </span>
                      <button
                        class="row__remove"
                        type="button"
                        aria-label={t("bot.bridges.remove", {
                          bridge: t(bridge.label),
                        })}
                        title={t("bot.bridges.remove", {
                          bridge: t(bridge.label),
                        })}
                        disabled={props.busy() || bridgePending()}
                        onClick={() => void setBridge(bridge.id, false)}
                      >
                        <Icon name="x" size="sm" />
                      </button>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </>
        }
      >
        <p class="bot-section__note">{t("bot.bridges.note")}</p>
        <div class="detail-list">
          <For each={CLI_BRIDGES}>
            {(bridge) => (
              <CheckRow
                label={t(bridge.label)}
                note={t(bridge.hint)}
                name={
                  props.isHome()
                    ? `cli_bridge_${bridge.id}`
                    : `cli_bridge_${props.computerId()}_${bridge.id}`
                }
                checked={bridgesShown().includes(bridge.id)}
                status={
                  bridgesShown().includes(bridge.id) ? t("bot.bridges.on") : t("bot.bridges.off")
                }
                showStatus
                disabled={props.busy() || bridgePending()}
                onChange={(checked) => void setBridge(bridge.id, checked)}
              />
            )}
          </For>
        </div>
      </Show>
      <Show when={bridgeError() !== null}>
        <p class="field__error" role="alert">
          {bridgeError()}
        </p>
      </Show>
    </>
  );
}

export default function ComputerTab(props: ComputerTabProps) {
  const hosted = () => isHostedComputer(props.computer());
  const ssh = () => props.computer()?.kind === "ssh";
  // What this Computer's daemon allows. A Space that names no capability leaves
  // the control off: an unnamed capability is one the panel does not offer, so a
  // Windows Computer never opens a grant it would refuse.
  const grantsOpen = () => (props.computer()?.supports_grants ?? false) === true;
  const fullOpen = () => (props.computer()?.supports_full_access ?? false) === true;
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
          known.id !== props.bot().computer &&
          !grantedIds().includes(known.id),
      );
  const accessOf = (id: string): Bot["computer_access"][string] =>
    props.bot().computer_access?.[id] ?? {
      full_access: false,
      grants: [],
      read_grants: [],
      cli_bridges: [],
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
    if (computer === "" || grantBusy()) return;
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
    const hosted = hostedState();
    if (hosted !== null) return hostedWorkerStateLabel(hosted);
    const sshWord = sshStateWithReason(computer);
    if (sshWord !== null) return sshWord;
    return computer.online ? t("chat.online") : t("chat.offline");
  };
  function targetName(): string {
    const target = targets().find((known) => known.id === props.target());
    return target ? targetLabel(target, targets()) : t("bot.computer.move.choose");
  }

  return (
    <>
      <section class="bot-section" aria-label={t("bot.section.computer")}>
        <h2 class="bot-section__title">{t("bot.section.computer")}</h2>
        <div class="detail-list">
          <Row label={t("bot.computer.name")}>
            <span>{props.computer()?.name ?? t("common.loading")}</span>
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
          <Show when={(props.computer()?.workspace ?? "") !== ""}>
            <Row
              label={t(
                props.computer()?.kind === "ssh"
                  ? "bot.computer.remoteDir"
                  : "bot.computer.workspace",
              )}
            >
              <span class="mono detail-row__path" title={props.computer()?.workspace}>
                {props.computer()?.workspace}
              </span>
            </Row>
          </Show>
          <Show when={props.computer()?.space}>
            <Row label={t("bot.computer.space")} inline>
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
                <select
                  class="input"
                  name="move_target"
                  aria-label={t("bot.computer.move.choose")}
                  disabled={props.busy() || targets().length === 0}
                  value={props.target()}
                  onChange={(event) =>
                    props.patch({ target: event.currentTarget.value, armedMove: false })
                  }
                >
                  <option value="">{t("bot.computer.move.choose")}</option>
                  <For each={targets()}>
                    {(target) => (
                      <option value={target.id}>{targetLabel(target, targets())}</option>
                    )}
                  </For>
                </select>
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
              const name = () => granted.computer?.name ?? granted.id;
              const online = () => granted.computer?.online === true;
              const kind = () =>
                granted.computer?.kind === "ssh" ? t("botGrants.ssh") : t("botGrants.local");
              const state = () =>
                sshState(granted.computer) ?? (online() ? t("chat.online") : t("chat.offline"));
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
                      <button
                        class="row__remove"
                        type="button"
                        aria-label={t("botGrants.remove", { computer: name() })}
                        title={t("botGrants.remove", { computer: name() })}
                        disabled={grantBusy()}
                        onClick={() => void removeGrant(granted.id)}
                      >
                        <Icon name="x" size="sm" />
                      </button>
                    </div>
                  </div>
                  {/* An SSH Computer serves no folder grant and no full access:
                      the remote account's own rights answer for it. */}
                  <Show
                    when={granted.computer?.kind !== "ssh"}
                    fallback={<p class="bot-section__note">{t("bot.access.machine")}</p>}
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
                      <Row label={t("bot.fullAccess.label")} inline>
                        <span>
                          {access().full_access ? t("bot.fullAccess.on") : t("bot.fullAccess.off")}
                        </span>
                      </Row>
                    </div>
                    <CliBridgesSection
                      bot={props.bot}
                      computer={() => granted.computer ?? null}
                      computerId={() => granted.id}
                      isHome={() => false}
                      busy={() => props.busy() || grantBusy()}
                      commands={props.commands}
                    />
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
              class="field"
              onSubmit={(event) => {
                event.preventDefault();
                void addGrant();
              }}
            >
              <span class="field__label">{t("botGrants.add")}</span>
              <div class="field-row">
                <select
                  class="input"
                  name="grant_computer"
                  aria-label={t("botGrants.add.choose")}
                  value={grantChoice()}
                  disabled={grantBusy()}
                  onChange={(event) => setGrantChoice(event.currentTarget.value)}
                >
                  <option value="">{t("botGrants.add.choose")}</option>
                  <For each={candidates()}>
                    {(candidate) => <option value={candidate.id}>{candidate.name}</option>}
                  </For>
                </select>
                <button
                  class="btn btn--quiet"
                  type="submit"
                  disabled={grantBusy() || grantChoice() === ""}
                >
                  {t("botGrants.add.action")}
                </button>
              </div>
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
            when={!hosted() && !ssh()}
            fallback={
              <p class="bot-section__note">
                {ssh() ? t("bot.access.machine") : t("bot.fullAccess.hosted")}
              </p>
            }
          >
            <div class="detail-list" ref={fullAccessWrap}>
              <Show when={fullOpen() || props.bot().full_access}>
                <CheckRow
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
                      <button
                        class="row__remove"
                        type="button"
                        aria-label={t("bot.folders.remove", { path })}
                        title={t("bot.folders.remove", { path })}
                        disabled={props.busy()}
                        onClick={() => void props.onGrantRemove(path)}
                      >
                        <Icon name="x" size="sm" />
                      </button>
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
                class="field"
                onSubmit={(event) => {
                  event.preventDefault();
                  void props.addGrant();
                }}
              >
                <span class="field__label">{t("bot.folders.add")}</span>
                <div class="field-row">
                  <input
                    class="input mono"
                    name="grant_path"
                    aria-label={t("bot.folders.add")}
                    placeholder={t("bot.folders.placeholder")}
                    value={props.grant()}
                    onInput={(event) => props.patch({ grant: event.currentTarget.value })}
                  />
                  <button
                    class="btn btn--quiet"
                    type="submit"
                    disabled={props.busy() || props.grant().trim() === ""}
                  >
                    {props.busy() ? t("bot.folders.adding") : t("common.add")}
                  </button>
                </div>
                <span class="field__hint">{t("bot.folders.hint")}</span>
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
                      <button
                        class="row__remove"
                        type="button"
                        aria-label={t("bot.folders.removeRead", { path })}
                        title={t("bot.folders.removeRead", { path })}
                        disabled={props.busy()}
                        onClick={() => void props.onReadGrantRemove(path)}
                      >
                        <Icon name="x" size="sm" />
                      </button>
                    </div>
                  )}
                </For>
              </div>
            </Show>
            <Show when={grantsOpen()}>
              <form
                class="field"
                onSubmit={(event) => {
                  event.preventDefault();
                  void props.addReadGrant();
                }}
              >
                <span class="field__label">{t("bot.folders.addRead")}</span>
                <div class="field-row">
                  <input
                    class="input mono"
                    name="read_grant_path"
                    aria-label={t("bot.folders.addRead")}
                    placeholder={t("bot.folders.placeholder")}
                    value={props.readGrant()}
                    onInput={(event) => props.patch({ readGrant: event.currentTarget.value })}
                  />
                  <button
                    class="btn btn--quiet"
                    type="submit"
                    disabled={props.busy() || props.readGrant().trim() === ""}
                  >
                    {props.busy() ? t("bot.folders.adding") : t("common.add")}
                  </button>
                </div>
                <span class="field__hint">{t("bot.folders.readHint")}</span>
              </form>
            </Show>

            <CliBridgesSection
              bot={props.bot}
              computer={props.computer}
              computerId={() => props.computer()?.id ?? ""}
              isHome={() => true}
              busy={props.busy}
              commands={props.commands}
            />
          </Show>
        </section>
      </Show>
    </>
  );
}
