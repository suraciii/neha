import { createSignal, For, Show, untrack } from "solid-js";
import type {
  Account,
  BoardView,
  Bot,
  Commands,
  Computer,
  GroupPrincipal,
  GroupRole,
  User,
} from "@/shared/api";
import { api } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName, botHomeIsLocal } from "@/shared/lib/computers";
import { canManageBoard, taskTags } from "@/shared/lib/domain";
import { dateTimeLabel } from "@/shared/lib/format";
import { createCopyFeedback } from "@/shared/lib/interaction";
import { freshRequestId } from "@/shared/lib/primitives";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input, Select } from "@/shared/ui/Field";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Switch from "@/shared/ui/Switch";
import TabBar from "@/shared/ui/TabBar";
import { boardCommandError } from "../model/errors";

interface BoardSettingsSheetProps {
  board: () => BoardView;
  account: Account;
  // A one-person Local Deployment keeps Board settings and Bots while dropping
  // every human sharing surface; its settings entry says what it opens.
  soloLocal?: boolean;
  users: User[];
  bots: Bot[];
  computers: Computer[];
  commands: Commands;
  /** Entry names the panel the reader came for; both share one sheet. */
  initialTab?: "settings" | "share";
  // Re-reads the Board after a write so the sheet shows the record's answer.
  onRefresh: () => Promise<void>;
  // Optional navigation to a Bot's memory or model settings.
  onOpenBotMemory?: (botId: string) => void;
  onOpenBotModel?: (botId: string) => void;
  onClose: () => void;
}

type BoardSettingsTab = "settings" | "share";

const ROLES: GroupRole[] = ["read", "post", "manage"];

function sameSet(left: readonly string[], right: readonly string[]): boolean {
  return [...left].sort().join("\u0000") === [...right].sort().join("\u0000");
}

// One Board's management sheet: Profile and Claimants save together on the
// settings tab, while Grants on the share tab are immediate. A manager reaches
// either tab without walking through the other form first.
export default function BoardSettingsSheet(props: BoardSettingsSheetProps) {
  // Seed editable fields once when the sheet opens so member grant refreshes do
  // not overwrite unsaved edits to the Board's name, description, labels, or
  // claimants. Only an explicit save or discard replaces that draft.
  const initial = untrack(() => props.board());
  const initialTab = untrack<BoardSettingsTab>(() =>
    props.soloLocal ? "settings" : (props.initialTab ?? "settings"),
  );
  const [name, setName] = createSignal(initial.name);
  const [description, setDescription] = createSignal(initial.description ?? "");
  const [claimants, setClaimants] = createSignal<string[]>([...initial.claimants]);
  const [tags, setTags] = createSignal(initial.tags.join(", "));
  const [tab, setTab] = createSignal<BoardSettingsTab>(initialTab);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [addUser, setAddUser] = createSignal("");
  const [addBot, setAddBot] = createSignal("");
  // One Grant row asks for confirmation at a time; Cancel or a successful
  // revoke closes it.
  const [revokeArmed, setRevokeArmed] = createSignal<string | null>(null);
  // These Bots were granted Post by an earlier save attempt whose Board update
  // failed. Keep them visible until the save is retried or the grant revoked.
  const [partialGrants, setPartialGrants] = createSignal<string[]>([]);
  const [partialArmed, setPartialArmed] = createSignal(false);
  const [closeArmed, setCloseArmed] = createSignal(false);
  // The invite link is fetched and copied in one gesture; its URL never enters
  // the sheet's text. A failed clipboard write keeps this URL so the retry does
  // not create a second invitation.
  const [inviting, setInviting] = createSignal(false);
  const [inviteError, setInviteError] = createSignal<string | null>(null);
  let pendingInviteUrl: string | null = null;
  const inviteCopy = createCopyFeedback();
  // Outside-Space invitations are created by a Space Owner or Admin, and only
  // for a Board that caller also manages. A Member's container Grant alone is
  // not enough authority for the Host's invitation write.
  const canShareOutside = () =>
    !props.soloLocal &&
    !props.board().archived &&
    props.account.is_admin &&
    canManageBoard(props.board(), props.account);

  const owner = () => props.board().owner;
  const archived = () => props.board().archived;
  const userName = (id: string) => props.users.find((known) => known.id === id)?.display_name ?? id;
  // The sheet names Bots without their Computers, so same-named Bots are told
  // apart by ID tail.
  const botLabel = (known: Bot) => botDisplayName(known, props.bots, []);
  const botName = (id: string) => {
    const known = props.bots.find((bot) => bot.id === id);
    return known ? botLabel(known) : id;
  };
  const memberIds = () =>
    props
      .board()
      .members.filter((known) => known.member.kind === "bot")
      .map((known) => known.member.id);
  const botMembers = () => props.board().members.filter((known) => known.member.kind === "bot");
  const userMembers = () =>
    props
      .board()
      .members.filter((known) => known.member.kind === "user" && known.member.id !== owner());
  const grantableUsers = () =>
    props.users.filter(
      (known) =>
        known.id !== owner() &&
        !props
          .board()
          .members.some((member) => member.member.kind === "user" && member.member.id === known.id),
    );
  const grantableBots = () =>
    props.bots.filter(
      (known) =>
        !props
          .board()
          .members.some((member) => member.member.kind === "bot" && member.member.id === known.id),
    );
  // The Bots the advanced claiming switch can speak for: every Bot already on
  // the Board, plus a claimant the record still names without a Grant.
  const boardBots = () => {
    const ids = new Set([...memberIds(), ...claimants()]);
    return props.bots.filter((known) => ids.has(known.id));
  };
  // A Local Bot joining a Board with other people or Everyone access gets one
  // gentle note. A Bot member, a chosen claimant, or a Bot about to be granted
  // counts as involved.
  const localBotInvolved = () => {
    const ids = [
      ...botMembers().map((known) => known.member.id),
      ...claimants(),
      ...(addBot() === "" ? [] : [addBot()]),
    ];
    return ids.some((id) => {
      const known = props.bots.find((bot) => bot.id === id);
      return known !== undefined && botHomeIsLocal(known, props.computers);
    });
  };
  const boardShared = () =>
    props.board().everyone !== undefined ||
    addUser() !== "" ||
    owner() !== props.account.id ||
    props
      .board()
      .members.some(
        (known) => known.member.kind === "user" && known.member.id !== props.account.id,
      );
  // The Bots this Board already carries or is about to carry: Bot members,
  // chosen claimants, and the Bot selected in the add picker.
  const involvedBots = () => {
    const ids = [
      ...botMembers().map((known) => known.member.id),
      ...claimants(),
      ...(addBot() === "" ? [] : [addBot()]),
    ];
    return [...new Set(ids)]
      .map((id) => props.bots.find((bot) => bot.id === id))
      .filter((known): known is Bot => known !== undefined);
  };
  const sharedMemoryBots = () => {
    if (!boardShared()) return [];
    return involvedBots().filter(
      (known) =>
        known.owner === props.account.id &&
        known.primary !== true &&
        (known.owner_memory_count ?? 0) > 0,
    );
  };
  const sharedPersonalModelBots = () => {
    if (!boardShared()) return [];
    return involvedBots().filter(
      (known) => known.owner === props.account.id && known.uses_personal_model === true,
    );
  };

  const dirty = () => {
    const current = props.board();
    return (
      name().trim() !== current.name ||
      description().trim() !== (current.description ?? "") ||
      !sameSet(taskTags(tags()), current.tags) ||
      !sameSet(claimants(), current.claimants)
    );
  };
  const pendingGrantIds = () => claimants().filter((id) => !memberIds().includes(id));
  const changedPermissions = () => pendingGrantIds().filter((id) => !partialGrants().includes(id));

  async function refreshQuietly(): Promise<void> {
    try {
      await props.onRefresh();
    } catch {
      // The write already has a clear error; a stale list can be retried next.
    }
  }

  // Runs one immediate Grant write and re-reads the Board on success. The
  // sheet treats every refusal the same way: it stays open with the reason.
  async function apply(write: () => Promise<unknown>): Promise<boolean> {
    if (busy()) return false;
    setBusy(true);
    setError(null);
    try {
      await write();
      await props.onRefresh();
      return true;
    } catch (reason) {
      setError(boardCommandError(reason));
      return false;
    } finally {
      setBusy(false);
    }
  }

  function setClaiming(id: string, on: boolean): void {
    if (archived() || partialGrants().includes(id)) return;
    setClaimants((known) => {
      if (on) return known.includes(id) ? known : [...known, id];
      return known.filter((candidate) => candidate !== id);
    });
  }

  async function save(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (busy() || archived() || name().trim() === "") return;
    setBusy(true);
    setError(null);
    setCloseArmed(false);
    const board = props.board().board;
    const grants = changedPermissions();
    const grantedNow: string[] = [];
    let wrote = false;
    try {
      for (const id of grants) {
        await props.commands.command("board_grant_set", {
          board,
          principal: { kind: "bot", id },
          role: "post",
        });
        grantedNow.push(id);
      }
      const trimmedDescription = description().trim();
      const heldDescription = props.board().description ?? "";
      const trimmedName = name().trim();
      const normalizedTags = taskTags(tags());
      await props.commands.command("board_update", {
        board,
        name: trimmedName,
        ...(trimmedDescription === heldDescription
          ? {}
          : trimmedDescription === ""
            ? { clear_description: true }
            : { description: trimmedDescription }),
        claimants: claimants(),
        tags: normalizedTags,
      });
      setName(trimmedName);
      setDescription(trimmedDescription);
      setTags(normalizedTags.join(", "));
      setPartialGrants((known) => known.filter((id) => !claimants().includes(id)));
      setPartialArmed(false);
      wrote = true;
    } catch (reason) {
      const stillPending = [...new Set([...partialGrants(), ...grantedNow])].filter((id) =>
        claimants().includes(id),
      );
      setPartialGrants(stillPending);
      setError(
        stillPending.length > 0
          ? `${t("boards.settings.partialTitle")} ${boardCommandError(reason)}`
          : boardCommandError(reason),
      );
    } finally {
      setBusy(false);
    }
    // Re-read after releasing the busy state so a read failure is never
    // mistaken for a failed write or mistaken for a granted permission.
    if (wrote) {
      try {
        await props.onRefresh();
      } catch {
        setError(t("settings.read.error"));
      }
    } else {
      await refreshQuietly();
    }
  }

  function grant(principal: GroupPrincipal, role: GroupRole) {
    void apply(() =>
      props.commands.command("board_grant_set", {
        board: props.board().board,
        principal,
        role,
      }),
    );
  }

  async function revoke(principal: GroupPrincipal): Promise<void> {
    const saved = await apply(() =>
      props.commands.command("board_grant_revoke", {
        board: props.board().board,
        principal,
      }),
    );
    if (!saved) return;
    setRevokeArmed(null);
    if (principal.kind === "bot") {
      setClaimants((known) => known.filter((id) => id !== principal.id));
      setPartialGrants((known) => known.filter((id) => id !== principal.id));
    }
  }

  async function revokeNewGrants(): Promise<void> {
    if (busy()) return;
    setBusy(true);
    setError(null);
    const remaining: string[] = [];
    try {
      for (const id of partialGrants()) {
        try {
          await props.commands.command("board_grant_revoke", {
            board: props.board().board,
            principal: { kind: "bot", id },
          });
          setClaimants((known) => known.filter((candidate) => candidate !== id));
        } catch (reason) {
          remaining.push(id);
          setError(boardCommandError(reason));
        }
      }
      setPartialGrants(remaining);
      setPartialArmed(false);
      await refreshQuietly();
    } finally {
      setBusy(false);
    }
  }

  async function copyInvite(): Promise<void> {
    if (inviting() || !canShareOutside()) return;
    setInviting(true);
    setInviteError(null);
    try {
      if (pendingInviteUrl === null) {
        const board = props.board();
        const label = Array.from(board.name.trim()).slice(0, 64).join("");
        const answer = await api.createSpaceInvitation(label, freshRequestId(), 1, undefined, {
          kind: "board",
          id: board.board,
        });
        const url = typeof answer?.url === "string" ? answer.url.trim() : "";
        if (url === "") {
          setInviteError(t("settings.invite.createFailed"));
          return;
        }
        pendingInviteUrl = url;
      }
      const outcome = await inviteCopy.copy(pendingInviteUrl);
      if (outcome === "failed") {
        setInviteError(t("settings.invite.copyFailed"));
        return;
      }
      pendingInviteUrl = null;
    } catch {
      setInviteError(t("settings.invite.createFailed"));
    } finally {
      setInviting(false);
    }
  }

  function requestClose(): void {
    if (busy()) return;
    if (dirty() || partialGrants().length > 0) {
      setCloseArmed(true);
      return;
    }
    props.onClose();
  }

  function revokeConfirm(name: string, principal: GroupPrincipal) {
    const key = principal.kind === "everyone" ? "everyone" : `${principal.kind}:${principal.id}`;
    return (
      <InlineConfirm
        armed={revokeArmed() === key}
        label={t("boards.grants.removeShort")}
        ariaLabel={t("boards.grants.remove", { name })}
        confirmLabel={t("boards.grants.removeShort")}
        hint={t("boards.grants.removeConfirm", { name })}
        disabled={busy()}
        working={busy()}
        actionClass="board-settings__remove"
        onArm={() => setRevokeArmed(key)}
        onCancel={() => setRevokeArmed((current) => (current === key ? null : current))}
        onConfirm={() => revoke(principal)}
      />
    );
  }

  function addMember(kind: "user" | "bot") {
    const id = kind === "user" ? addUser() : addBot();
    if (id === "" || archived()) return;
    void apply(() =>
      props.commands.command("board_grant_set", {
        board: props.board().board,
        principal: { kind, id },
        role: "post",
      }),
    ).then((saved) => {
      if (!saved) return;
      if (kind === "user") setAddUser("");
      else {
        setAddBot("");
        // A Bot joining the Board claims ready Tasks by default, the same as
        // one chosen in the Board form; the Advanced switch turns it off.
        setClaimants((known) => (known.includes(id) ? known : [...known, id]));
      }
    });
  }

  function everyoneRole(value: string) {
    if (value === "none") {
      void revoke({ kind: "everyone" });
      return;
    }
    if (archived()) return;
    if (value === "read" || value === "post") grant({ kind: "everyone" }, value);
  }

  function grantsSection() {
    return (
      <section
        class="board-settings__grants"
        aria-label={props.soloLocal ? t("group.members.bots") : t("boards.grants")}
      >
        <h3 class="board-settings__title">
          {props.soloLocal ? t("boards.settings.bots") : t("boards.grants")}
        </h3>

        <Show when={!props.soloLocal}>
          <div class="board-settings__grant board-settings__grant--owner">
            <span class="board-settings__who">{userName(owner())}</span>
            <Badge>{t("boards.grants.owner")}</Badge>
            <Badge>{t("group.role.manage")}</Badge>
          </div>

          <div class="board-settings__grant">
            <span class="board-settings__who">{t("boards.grants.everyone")}</span>
            <Select
              class="board-settings__role"
              ariaLabel={t("boards.grants.roleFor", { name: t("boards.grants.everyone") })}
              value={props.board().everyone ?? "none"}
              disabled={busy() || (archived() && (props.board().everyone ?? "none") === "none")}
              onChange={(event) => everyoneRole(event.currentTarget.value)}
            >
              <option value="none">{t("boards.grants.noneRole")}</option>
              <option value="read" disabled={archived()}>
                {t("group.role.read")}
              </option>
              <option value="post" disabled={archived()}>
                {t("group.role.post")}
              </option>
            </Select>
            <span class="field__hint board-settings__hint">{t("boards.grants.everyoneHint")}</span>
          </div>

          <For each={userMembers()}>
            {(member) => (
              <div class="board-settings__grant">
                <span class="board-settings__who">{userName(member.member.id)}</span>
                <Select
                  class="board-settings__role"
                  ariaLabel={t("boards.grants.roleFor", { name: userName(member.member.id) })}
                  value={member.role ?? "read"}
                  disabled={busy() || archived()}
                  onChange={(event) => {
                    if (archived()) return;
                    const role = event.currentTarget.value;
                    if (role === "read" || role === "post" || role === "manage") {
                      grant({ kind: "user", id: member.member.id }, role);
                    }
                  }}
                >
                  <For each={ROLES}>
                    {(role) => <option value={role}>{t(`group.role.${role}`)}</option>}
                  </For>
                </Select>
                {revokeConfirm(userName(member.member.id), {
                  kind: "user",
                  id: member.member.id,
                })}
              </div>
            )}
          </For>
        </Show>

        <For each={botMembers()}>
          {(member) => (
            <div class="board-settings__grant">
              <span class="board-settings__who">{botName(member.member.id)}</span>
              <Show when={!props.soloLocal}>
                <Badge>{t("group.role.post")}</Badge>
              </Show>
              {revokeConfirm(botName(member.member.id), {
                kind: "bot",
                id: member.member.id,
              })}
            </div>
          )}
        </For>

        <Show when={!props.soloLocal && userMembers().length === 0 && botMembers().length === 0}>
          <p class="field__hint">{t("boards.grants.none")}</p>
        </Show>

        <Show when={!props.soloLocal}>
          <div class="board-settings__add">
            <label class="field board-settings__pick" for="board-add-user">
              <span class="field__label">{t("boards.grants.addUser")}</span>
              <Select
                id="board-add-user"
                value={addUser()}
                disabled={busy() || archived()}
                onChange={(event) => setAddUser(event.currentTarget.value)}
              >
                <option value="">{t("boards.grants.chooseUser")}</option>
                <For each={grantableUsers()}>
                  {(user) => <option value={user.id}>{user.display_name}</option>}
                </For>
              </Select>
            </label>
            <Button
              variant="quiet"
              ariaLabel={t("boards.grants.addUser")}
              disabled={busy() || archived() || addUser() === ""}
              onClick={() => addMember("user")}
            >
              {t("boards.grants.add")}
            </Button>
          </div>
        </Show>
        <div class="board-settings__add">
          <label class="field board-settings__pick" for="board-add-bot">
            <span class="field__label">{t("boards.grants.addBot")}</span>
            <Select
              id="board-add-bot"
              value={addBot()}
              disabled={busy() || archived()}
              onChange={(event) => setAddBot(event.currentTarget.value)}
            >
              <option value="">{t("boards.grants.chooseBot")}</option>
              <For each={grantableBots()}>
                {(bot) => <option value={bot.id}>{botLabel(bot)}</option>}
              </For>
            </Select>
          </label>
          <Button
            variant="quiet"
            ariaLabel={t("boards.grants.addBot")}
            disabled={busy() || archived() || addBot() === ""}
            onClick={() => addMember("bot")}
          >
            {t("boards.grants.add")}
          </Button>
        </div>
      </section>
    );
  }

  return (
    <DialogShell
      title={t("boards.settings.title")}
      closeLabel={t("common.close")}
      size="md"
      class="board-settings"
      busy={busy()}
      onClose={requestClose}
      onEscape={() => {
        if (closeArmed()) {
          setCloseArmed(false);
          return false;
        }
        if (dirty() || partialGrants().length > 0) {
          setCloseArmed(true);
          return false;
        }
        return true;
      }}
      footer={{
        cancel: { label: t("common.close"), onClick: requestClose, disabled: busy() },
      }}
    >
      <Show when={archived()}>
        <Banner tone="info" class="board-settings__note">
          {t("boards.archivedManage")}
        </Banner>
      </Show>

      <Show when={closeArmed()}>
        <Banner
          tone="warning"
          class="board-settings__leave"
          action={
            <div class="board-settings__leave-actions">
              <Button variant="quiet" size="sm" onClick={() => setCloseArmed(false)}>
                {t("boards.settings.keepEditing")}
              </Button>
              <Button variant="danger" size="sm" onClick={props.onClose}>
                {t("boards.settings.discard")}
              </Button>
            </div>
          }
        >
          <strong>{t("boards.settings.closeDirtyTitle")}</strong>
          <small class="field__hint">
            {partialGrants().length > 0
              ? t("boards.settings.closePartialHint")
              : t("boards.settings.closeDirtyHint")}
          </small>
        </Banner>
      </Show>

      <Show when={!props.soloLocal}>
        <TabBar class="board-settings__tabs" label={t("boards.settings.title")}>
          <button
            type="button"
            role="tab"
            class="tab-pill"
            aria-selected={tab() === "settings" ? "true" : "false"}
            tabindex={tab() === "settings" ? 0 : -1}
            onClick={() => {
              setTab("settings");
              setCloseArmed(false);
            }}
          >
            {t("boards.settings.tabSettings")}
          </button>
          <button
            type="button"
            role="tab"
            class="tab-pill"
            aria-selected={tab() === "share" ? "true" : "false"}
            tabindex={tab() === "share" ? 0 : -1}
            onClick={() => {
              setTab("share");
              setCloseArmed(false);
            }}
          >
            {t("boards.settings.tabShare")}
          </button>
        </TabBar>
      </Show>

      <Show when={tab() === "settings"}>
        <form class="board-settings__form" onSubmit={(event) => void save(event)}>
          <p class="field__hint board-settings__meta">
            <Show when={!props.soloLocal}>
              {t("boards.owner")}: {userName(owner())} ·{" "}
            </Show>
            {t("boards.created", { when: dateTimeLabel(props.board().created) })}
          </p>
          <Field label={t("boards.name")}>
            <Input
              name="settings_name"
              value={name()}
              disabled={busy() || archived()}
              onInput={(event) => setName(event.currentTarget.value)}
            />
          </Field>
          <Field label={t("boards.description")}>
            <Input
              name="settings_description"
              maxlength={280}
              value={description()}
              disabled={busy() || archived()}
              placeholder={t("boards.descriptionPlaceholder")}
              onInput={(event) => setDescription(event.currentTarget.value)}
            />
          </Field>
          {/* A Bot on the Board claims ready Tasks unless its switch is turned
              off here; the Board form's single Bot list always starts with
              claiming on. */}
          <Show when={boardBots().length > 0}>
            <Disclosure class="board-settings__advanced" title={t("boards.advanced.title")}>
              <span class="field__hint">{t("boards.advanced.claimantsHint")}</span>
              <fieldset class="board-settings__choices">
                <legend class="field__label">{t("boards.advanced.claimants")}</legend>
                <For each={boardBots()}>
                  {(bot) => {
                    const pending = () => partialGrants().includes(bot.id);
                    return (
                      <div class="board-settings__choice">
                        <span class="board-settings__who">{botLabel(bot)}</span>
                        <Switch
                          class="board-settings__claim-switch"
                          checked={claimants().includes(bot.id) || pending()}
                          disabled={busy() || archived() || pending()}
                          ariaLabel={t("boards.advanced.claimFor", { name: botLabel(bot) })}
                          onChange={(on) => setClaiming(bot.id, on)}
                        >
                          {t("boards.advanced.claim")}
                        </Switch>
                      </div>
                    );
                  }}
                </For>
                <Show when={archived()}>
                  <span class="field__hint">{t("boards.archivedManage")}</span>
                </Show>
              </fieldset>
            </Disclosure>
          </Show>
          <Field label={t("boards.tags")}>
            <Input
              name="settings_tags"
              value={tags()}
              disabled={busy() || archived()}
              placeholder={t("boards.tagsPlaceholder")}
              onInput={(event) => setTags(event.currentTarget.value)}
            />
          </Field>

          <Show
            when={partialGrants().length > 0}
            fallback={
              <Show
                when={changedPermissions().length > 0}
                fallback={
                  <div class="board-settings__actions">
                    <span class="field__hint">
                      {dirty() ? t("boards.settings.unsaved") : t("boards.settings.saved")}
                    </span>
                    <Button
                      variant="primary"
                      type="submit"
                      disabled={busy() || archived() || !dirty() || name().trim() === ""}
                    >
                      {busy() ? t("boards.saving") : t("boards.save")}
                    </Button>
                  </div>
                }
              >
                <div class="board-settings__grant-warning" role="note">
                  <strong>
                    {t("boards.claimantsGrantHint", {
                      name: changedPermissions().map(botName).join("、"),
                    })}
                  </strong>
                </div>
                <div class="board-settings__actions">
                  <span class="field__hint">
                    {dirty() ? t("boards.settings.unsaved") : t("boards.settings.saved")}
                  </span>
                  <Button
                    variant="primary"
                    type="submit"
                    disabled={busy() || archived() || !dirty() || name().trim() === ""}
                  >
                    {busy() ? t("boards.saving") : t("boards.settings.saveGrant")}
                  </Button>
                </div>
              </Show>
            }
          >
            <Banner tone="warning" class="board-settings__partial">
              <strong>{t("boards.settings.partialTitle")}</strong>
              <small class="field__hint">{t("boards.settings.partialHint")}</small>
            </Banner>
            <Show when={changedPermissions().length > 0}>
              <div class="board-settings__grant-warning" role="note">
                <strong>
                  {t("boards.claimantsGrantHint", {
                    name: changedPermissions().map(botName).join("、"),
                  })}
                </strong>
              </div>
            </Show>
            <div class="board-settings__actions">
              <span class="field__hint">{t("boards.settings.partialHint")}</span>
              <Button
                variant={changedPermissions().length > 0 ? "primary" : "quiet"}
                type="button"
                disabled={busy() || archived() || name().trim() === ""}
                onClick={() => {
                  const form = document.querySelector<HTMLFormElement>(".board-settings__form");
                  form?.requestSubmit();
                }}
              >
                {busy()
                  ? t("boards.saving")
                  : changedPermissions().length > 0
                    ? t("boards.settings.saveGrant")
                    : t("boards.settings.retrySave")}
              </Button>
            </div>
            <Show
              when={partialArmed()}
              fallback={
                <Button
                  variant="quiet"
                  type="button"
                  disabled={busy()}
                  onClick={() => setPartialArmed(true)}
                >
                  {t("boards.settings.revokeGranted")}
                </Button>
              }
            >
              <fieldset class="confirm board-settings__partial-confirm">
                <legend class="sr-only">{t("boards.settings.revokeGrantedConfirm")}</legend>
                <strong aria-hidden="true">{t("boards.settings.revokeGrantedConfirm")}</strong>
                <small class="field__hint">{t("boards.settings.revokeGrantedHint")}</small>
                <div class="actions">
                  <Button variant="quiet" size="sm" onClick={() => setPartialArmed(false)}>
                    {t("common.cancel")}
                  </Button>
                  <Button variant="danger" size="sm" onClick={() => void revokeNewGrants()}>
                    {t("boards.settings.revokeGranted")}
                  </Button>
                </div>
              </fieldset>
            </Show>
          </Show>

          <Show when={props.soloLocal}>{grantsSection()}</Show>
        </form>
      </Show>

      <Show when={tab() === "share" && !props.soloLocal}>
        <Show when={canShareOutside()}>
          <div class="board-settings__invite">
            <p class="field__hint board-settings__invite-note">{t("settings.invite.boardNote")}</p>
            <Button
              variant="quiet"
              icon={inviteCopy.state() === "copied" ? "check" : "copy"}
              loading={inviting()}
              disabled={busy() || inviting()}
              onClick={() => void copyInvite()}
            >
              {inviteCopy.state() === "copied"
                ? t("settings.people.copied")
                : t("settings.invite.copy")}
            </Button>
            <Show when={inviteError()}>
              {(message) => (
                <p class="board-settings__invite-note" role="status">
                  {message()}
                </p>
              )}
            </Show>
            <span class="sr-only" role="status" aria-live="polite">
              {inviteCopy.state() === "copied" ? t("settings.people.copied") : ""}
            </span>
          </div>
        </Show>
        {grantsSection()}
        <Show when={localBotInvolved() && boardShared()}>
          <p class="field__hint" data-local-bot-note>
            {t("collaboration.localBotNote")}
          </p>
        </Show>
        <For each={sharedMemoryBots()}>
          {(known) => (
            <p class="field__hint" data-shared-memory-note data-bot-id={known.id}>
              <Show when={sharedMemoryBots().length > 1}>
                <strong>{botName(known.id)}: </strong>
              </Show>
              {props.onOpenBotMemory
                ? t("bot.share.memoryNote", { count: known.owner_memory_count ?? 0 })
                : t("bot.share.memoryNoteWhere", {
                    count: known.owner_memory_count ?? 0,
                  })}
              <Show when={props.onOpenBotMemory}>
                {" "}
                <Button variant="link" onClick={() => props.onOpenBotMemory?.(known.id)}>
                  {t("bot.share.memoryAction")}
                </Button>
              </Show>
            </p>
          )}
        </For>
        <For each={sharedPersonalModelBots()}>
          {(known) => (
            <p class="field__hint" data-shared-personal-model-note data-bot-id={known.id}>
              <Show when={sharedPersonalModelBots().length > 1}>
                <strong>{botName(known.id)}: </strong>
              </Show>
              {props.onOpenBotModel
                ? t("bot.share.personalModelNote")
                : t("bot.share.personalModelNoteWhere")}
              <Show when={props.onOpenBotModel}>
                {" "}
                <Button variant="link" onClick={() => props.onOpenBotModel?.(known.id)}>
                  {t("bot.share.switchModel")}
                </Button>
              </Show>
            </p>
          )}
        </For>
      </Show>

      <Show when={error()}>
        {(said) => (
          <Banner tone="error" class="board-settings__error">
            {said()}
          </Banner>
        )}
      </Show>
    </DialogShell>
  );
}
