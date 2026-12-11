import { type Accessor, For, Show } from "solid-js";
import type { Bot, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import CheckRow from "@/shared/ui/CheckRow";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { type Draft, targetLabel } from "../../model/botPanel";
import { computerKind, computerSharing } from "../../model/computer";
import Row from "./Row";

interface ComputerTabProps {
  // BotPanel.computer: where the Bot works.
  computer: Accessor<Computer | null>;
  // BotPanel's Show callback: the Bot whose grants and full access are shown.
  bot: Accessor<Bot>;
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
// no full access. A missing Computer keeps the original hosted-by-default branch.
export function isHostedComputer(computer: Computer | null): boolean {
  return computer?.kind !== "local";
}

// The Computer's kind in the reader's words, shared with the panel header.
export function computerKindLabel(computer: Computer | null): string {
  if (computer === null) return t("common.loading");
  return computerKind(computer);
}

// The other Computers this User owns, which is where a Bot may move. A move
// works between Hosted and Local Computers in either direction, so the list
// names every one of them.
export function moveTargets(computer: Computer | null, computers: Computer[]): Computer[] {
  return computers.filter((known) => known.id !== computer?.id);
}

export default function ComputerTab(props: ComputerTabProps) {
  const hosted = () => isHostedComputer(props.computer());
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
  const kindLabel = () => computerKindLabel(props.computer());
  const sharingLabel = () => {
    const computer = props.computer();
    return computer === null ? t("common.loading") : computerSharing(computer.sharing);
  };
  const statusLabel = () => {
    const computer = props.computer();
    if (computer === null) return t("common.loading");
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
          <Row label={t("bot.computer.status")}>
            <span>{statusLabel()}</span>
          </Row>
          <Show when={(props.computer()?.workspace ?? "") !== ""}>
            <Row label={t("bot.computer.workspace")}>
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
            <Show when={hosted() && !props.computer()?.space}>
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

      {/* What the Bot may write is the owner's machine configuration:
          a User it is shared with never reads or changes it. */}
      <Show when={props.isOwner()}>
        <section class="bot-section" aria-label={t("bot.computer.what")}>
          <h2 class="bot-section__title">{t("bot.computer.what")}</h2>

          <Show
            when={!hosted()}
            fallback={<p class="bot-section__note">{t("bot.fullAccess.hosted")}</p>}
          >
            <div class="detail-list">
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

            <Show when={props.armedFull()}>
              <div class="risk">
                <p class="risk__text">{t("bot.fullAccess.risk")}</p>
                <div class="risk__actions">
                  <button
                    class="btn btn--quiet"
                    type="button"
                    onClick={() => props.patch({ armedFull: false, fullWanted: null })}
                  >
                    {t("common.cancel")}
                  </button>
                  <button
                    class="btn btn--primary"
                    type="button"
                    disabled={props.busy()}
                    onClick={() => void props.fullAccess(true)}
                  >
                    {t("bot.fullAccess.confirm")}
                  </button>
                </div>
              </div>
            </Show>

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
          </Show>
        </section>
      </Show>
    </>
  );
}
