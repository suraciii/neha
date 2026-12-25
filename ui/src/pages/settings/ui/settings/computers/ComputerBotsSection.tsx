// The Bots a Computer serves and the picker that lets one more in. The rows
// carry the relation ("Runs here" / "Also allowed here") at the end, except on
// a fenced machine where each Bot's own file access differs: there the access
// stays on the row and the relation sits under the Bot's name. The section owns
// the grant flow, its inline confirmations, and the focus those controls
// return to the section's menus.
import { createSignal, For, onCleanup, Show, untrack } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import { type Bot, type Computer, computerOffersScreen } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { rosterLabelOf, rowActionLabel, sharesExecutionIdentity } from "./presentation";
import type { ComputersViewContext } from "./types";

export default function ComputerBotsSection(props: {
  ctx: ComputersViewContext;
  computer: () => Computer;
}) {
  const ctx = props.ctx;
  const sectionProps = ctx.props;
  const { model, state } = ctx;
  const {
    botHasDetail,
    accessOf: botAccessOf,
    accessFactsOf,
    botName,
    homeBotsOf,
    grantedBotsOf,
    grantCandidatesOf,
    canGrant,
    displayName,
  } = model;
  const { armedBotGrantRevoke, setArmedBotGrantRevoke } = state;
  const [expandedBots, setExpandedBots] = createSignal<string[]>([]);
  const [grantComputer, setGrantComputer] = createSignal<string | null>(null);
  const [revokeError, setRevokeError] = createSignal<string | null>(null);
  const botRows = new Map<string, HTMLButtonElement>();
  const grantTriggers = new Map<string, HTMLButtonElement>();
  let firstGrant: HTMLButtonElement | undefined;
  let alive = true;
  onCleanup(() => {
    alive = false;
  });

  function beginGrant(computer: string) {
    firstGrant = undefined;
    setGrantComputer(computer);
    queueMicrotask(() => {
      if (firstGrant?.isConnected) firstGrant.focus();
    });
  }

  // Closing the picker puts the keyboard back on the control that opened it,
  // the way the row menus do.
  function focusGrantTrigger(computer: string) {
    queueMicrotask(() => {
      const trigger = grantTriggers.get(computer);
      if (trigger?.isConnected && !trigger.disabled) trigger.focus();
    });
  }

  function cancelGrant() {
    const computer = grantComputer();
    setGrantComputer(null);
    if (computer !== null) focusGrantTrigger(computer);
  }

  async function grantBot(computer: string, bot: string) {
    if (sectionProps.busy) return;
    sectionProps.onNote(null);
    if (await sectionProps.onGrantBot(computer, bot)) {
      if (!alive || props.computer().id !== computer) return;
      setGrantComputer(null);
      sectionProps.onNote("settingsGrants.grant.done");
      // The granted Bot now has a row of its own; its row is the best place
      // for the keyboard after the picker closes.
      queueMicrotask(() => {
        const granted = botRows.get(`${computer}:${bot}:granted`);
        if (granted?.isConnected) granted.focus();
        else focusGrantTrigger(computer);
      });
    }
  }

  async function revokeBotGrant(computer: string, bot: string) {
    if (sectionProps.busy) return;
    sectionProps.onNote(null);
    setRevokeError(null);
    if (await sectionProps.onRevokeBotGrant(computer, bot)) {
      if (!alive || props.computer().id !== computer) return;
      setArmedBotGrantRevoke(null);
      sectionProps.onNote("settingsGrants.revoke.done");
      // The granted row is gone; the Computer's menu is the stable control the
      // keyboard returns to instead of the removed button.
      queueMicrotask(() => {
        const trigger = ctx.menuTriggers.get(computer);
        if (trigger?.isConnected && !trigger.disabled) trigger.focus();
        else ctx.focusDialogClose();
      });
      return;
    }
    if (!alive || props.computer().id !== computer) return;
    // A refused write leaves the access in place; keep the confirmation and
    // show the refusal where the reader acted.
    setRevokeError(t("settingsGrants.revoke.failed"));
  }

  function toggleBot(key: string) {
    setExpandedBots((current) =>
      current.includes(key) ? current.filter((known) => known !== key) : [...current, key],
    );
  }

  // A plain Local Computer runs every Bot as the machine user, so the row says
  // which roster it belongs to; the identity itself is stated once in Device
  // permissions. A fenced machine keeps the Bot's own access on the row and
  // moves the relation under the name.
  const sharedIdentity = () => sharesExecutionIdentity(props.computer());
  // A fenced machine keeps each Bot's own file access at the end of its row, so
  // its relation to the Computer sits under the name instead. The relation is
  // worth stating only when the card actually holds two rosters.
  const relationUnderName = () => !sharedIdentity() && grantedBotsOf(props.computer()).length > 0;
  const trailingOf = (known: Bot, granted: boolean) =>
    sharedIdentity() ? rosterLabelOf(granted) : botAccessOf(known, props.computer());

  function renderBotRow(computer: () => Computer, known: Bot, granted: boolean) {
    // The keyed row owns this identity for its lifetime. Names, pictures and
    // access below still follow the live record.
    const key = untrack(() => `${computer().id}:${known.id}:${granted ? "granted" : "home"}`);
    const panelId = `computer-bot-${key}`;
    const expandable = () => botHasDetail(computer(), known, granted);
    const armed = () => {
      const current = armedBotGrantRevoke();
      return (
        granted &&
        current !== null &&
        current.computer === computer().id &&
        current.bot === known.id
      );
    };
    const open = () => armed() || expandedBots().includes(key);
    const access = () => trailingOf(known, granted);
    const facts = () => accessFactsOf(known, computer());
    const name = () => botName(known);
    const body = (
      <>
        <BotAvatar name={known.name} picture={known.picture} size="md" />
        <span class="computer-bot__text">
          <span class="computer-bot__name">{name()}</span>
          <Show when={relationUnderName()}>
            <span class="computer-bot__relation">{rosterLabelOf(granted)}</span>
          </Show>
        </span>
        <span class="computer-bot__access">{access()}</span>
      </>
    );
    return (
      <div class="computer-bot">
        <Show
          when={expandable()}
          fallback={<div class="computer-bot__row computer-bot__row--static">{body}</div>}
        >
          <button
            class="computer-bot__row"
            type="button"
            aria-expanded={open() ? "true" : "false"}
            aria-controls={panelId}
            aria-label={
              open()
                ? t("settings.computers.bot.hide", {
                    name: name(),
                  })
                : t("settings.computers.bot.show", {
                    name: name(),
                    access: access(),
                  })
            }
            ref={(element) => botRows.set(key, element)}
            onClick={() => toggleBot(key)}
          >
            {body}
            <Icon
              name={open() ? "chevron-up" : "chevron-down"}
              size="sm"
              class="computer-bot__chevron"
            />
          </button>
          <Show when={open()}>
            <div class="computer-bot__detail" id={panelId}>
              <Show when={facts().full_access}>
                <p class="computer-bot__note">
                  {t("settings.computers.bot.fullAccess", { name: name() })}
                </p>
              </Show>
              <Show when={facts().grants.length > 0}>
                <p class="computer-bot__paths mono">
                  {t("settings.computers.access.readWriteList", {
                    paths: facts().grants.join(", "),
                  })}
                </p>
              </Show>
              <Show when={facts().read_grants.length > 0}>
                <p class="computer-bot__paths mono">
                  {t("settings.computers.access.readOnlyList", {
                    paths: facts().read_grants.join(", "),
                  })}
                </p>
              </Show>
              <div class="computer-bot__actions">
                <Show when={computerOffersScreen(computer()) && !granted}>
                  <Button
                    variant="quiet"
                    size="sm"
                    disabled={sectionProps.busy}
                    onClick={() => sectionProps.onOpenDesktop(known.id)}
                  >
                    <Icon name="monitor" size="sm" />
                    {t("settings.computers.bot.openScreen", { name: name() })}
                  </Button>
                </Show>
                <Show when={granted}>
                  {/* One instance owns both the Revoke trigger and its
                      confirmation, so arming moves focus to Cancel and Escape
                      returns to the button instead of closing Settings. */}
                  <InlineConfirm
                    armed={armed()}
                    label={t("settingsGrants.revoke.confirm")}
                    ariaLabel={t("settingsGrants.revoke.label", {
                      name: name(),
                      computer: displayName(computer()),
                    })}
                    confirmLabel={t("settingsGrants.revoke.confirm")}
                    hint={t("settingsGrants.revoke.consequence", {
                      name: name(),
                      computer: displayName(computer()),
                    })}
                    disabled={sectionProps.busy}
                    fallback={() => botRows.get(key) ?? ctx.menuTriggers.get(computer().id)}
                    onArm={() => {
                      setRevokeError(null);
                      setExpandedBots((current) =>
                        current.includes(key) ? current : [...current, key],
                      );
                      setArmedBotGrantRevoke({ computer: computer().id, bot: known.id });
                    }}
                    onCancel={() => {
                      setRevokeError(null);
                      setArmedBotGrantRevoke(null);
                    }}
                    onConfirm={() => revokeBotGrant(computer().id, known.id)}
                  />
                </Show>
              </div>
            </div>
          </Show>
        </Show>
      </div>
    );
  }

  const home = () => homeBotsOf(props.computer());
  const granted = () => grantedBotsOf(props.computer());
  const total = () => home().length + granted().length;

  return (
    <section class="computer-bots" aria-labelledby="computer-bots-title">
      <div class="computer-bots__titlebar">
        <h3 class="computer-bots__title" id="computer-bots-title">
          {t("settings.computers.bots.title")}
        </h3>
        <Show when={canGrant(props.computer())}>
          <Button
            variant="quiet"
            size="sm"
            class="computer-bots__grant"
            ariaLabel={rowActionLabel(
              t("settings.computers.bots.authorize"),
              displayName(props.computer()),
            )}
            ref={(element) => grantTriggers.set(props.computer().id, element)}
            disabled={sectionProps.busy}
            onClick={() => beginGrant(props.computer().id)}
          >
            <Icon name="plus" size="sm" />
            {t("settings.computers.bots.authorize")}
          </Button>
        </Show>
      </div>

      {/* The rows share one surface under the group title, with hairlines
          between them: an empty list, a note, an error, and the open grant
          picker all belong to that same group. */}
      <div class="computer-bots__surface">
        <Show
          when={total() > 0}
          fallback={<p class="computer-bots__empty">{t("settings.computers.bots.none")}</p>}
        >
          <For each={home()}>{(known) => renderBotRow(props.computer, known, false)}</For>
          <For each={granted()}>{(known) => renderBotRow(props.computer, known, true)}</For>
        </Show>

        <Show
          when={
            props.computer().sharing === "exclusive" && total() > 0 && !canGrant(props.computer())
          }
        >
          <p class="computer-bots__note">{t("settings.computers.bots.exclusive")}</p>
        </Show>
        <Show when={revokeError()}>
          {(message) => (
            <p class="computer-bots__error" role="alert">
              {message()}
            </p>
          )}
        </Show>

        <Show when={canGrant(props.computer()) && grantComputer() === props.computer().id}>
          <div class="computer-grant">
            <span class="row__meta">{t("settingsGrants.grant.choose")}</span>
            <div class="computer-grant__choices">
              <For each={grantCandidatesOf(props.computer())}>
                {(known) => (
                  <Button
                    ref={(element) => {
                      firstGrant ??= element;
                    }}
                    variant="soft"
                    size="sm"
                    ariaLabel={t("settingsGrants.grant.label", {
                      name: botName(known),
                      computer: displayName(props.computer()),
                    })}
                    disabled={sectionProps.busy}
                    onClick={() => void grantBot(props.computer().id, known.id)}
                  >
                    <BotAvatar name={known.name} picture={known.picture} size="sm" />
                    {botName(known)}
                  </Button>
                )}
              </For>
              <Button
                variant="quiet"
                size="sm"
                disabled={sectionProps.busy}
                onClick={() => cancelGrant()}
              >
                {t("common.cancel")}
              </Button>
            </div>
          </div>
        </Show>
      </div>
    </section>
  );
}
