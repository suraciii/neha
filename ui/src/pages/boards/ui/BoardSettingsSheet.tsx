import { createSignal, For, Show } from "solid-js";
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
import { t } from "@/shared/i18n";
import { botDisplayName, botHomeIsLocal } from "@/shared/lib/computerIdentity";
import { taskTags } from "@/shared/lib/domain";
import DialogShell from "@/shared/ui/DialogShell";
import { boardCommandError } from "../model/errors";

interface BoardSettingsSheetProps {
  board: () => BoardView;
  account: Account;
  users: User[];
  bots: Bot[];
  computers: Computer[];
  commands: Commands;
  // Re-reads the Board after a write so the sheet shows the record's answer.
  onRefresh: () => Promise<void>;
  onClose: () => void;
}

const ROLES: GroupRole[] = ["read", "post", "manage"];

// One Board's management sheet: its name, labels, claimant Bots, and Grants.
// Every Grant write is immediate; the name and labels save together. An
// archived Board keeps these writes: the Space only withholds Messages,
// Canvas, and Task changes, so a manager can still revoke a leaked Grant
// without restoring the Board's scheduling.
export default function BoardSettingsSheet(props: BoardSettingsSheetProps) {
  const [name, setName] = createSignal(props.board().name);
  const [description, setDescription] = createSignal(props.board().description ?? "");
  const [claimants, setClaimants] = createSignal<string[]>([...props.board().claimants]);
  const [tags, setTags] = createSignal(props.board().tags.join(", "));
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [addUser, setAddUser] = createSignal("");
  const [addBot, setAddBot] = createSignal("");

  const owner = () => props.board().owner;
  const userName = (id: string) => props.users.find((known) => known.id === id)?.display_name ?? id;
  // The sheet names Bots without their Computers, so same-named Bots are told
  // apart by ID tail.
  const botLabel = (known: Bot) => botDisplayName(known, props.bots, []);
  const botName = (id: string) => {
    const known = props.bots.find((bot) => bot.id === id);
    return known ? botLabel(known) : id;
  };
  const roleName = (role: GroupRole | undefined): string =>
    role === undefined ? "—" : t(`group.role.${role}`);
  const userMembers = () =>
    props
      .board()
      .members.filter((known) => known.member.kind === "user" && known.member.id !== owner());
  const botMembers = () => props.board().members.filter((known) => known.member.kind === "bot");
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

  async function toggleClaimant(id: string): Promise<void> {
    if (claimants().includes(id)) {
      setClaimants(claimants().filter((known) => known !== id));
      return;
    }
    // A claimant only schedules when it also holds a Board Post Grant. Checking
    // a Bot that is not yet a member grants it Post first, so the choice takes
    // effect instead of naming a Bot the scheduler never sees.
    const member = botMembers().some(
      (known) => known.member.kind === "bot" && known.member.id === id,
    );
    if (!member) {
      const granted = await apply(() =>
        props.commands.command("board_grant_set", {
          board: props.board().board,
          principal: { kind: "bot", id },
          role: "post",
        }),
      );
      if (!granted) return;
    }
    setClaimants([...claimants(), id]);
  }

  // Runs one management write and re-reads the Board on success. The sheet
  // treats every refusal the same way: it stays open with the reason.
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

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (name().trim() === "") return;
    const trimmedDescription = description().trim();
    const heldDescription = props.board().description ?? "";
    const saved = await apply(() =>
      props.commands.command("board_update", {
        board: props.board().board,
        name: name().trim(),
        ...(trimmedDescription === heldDescription
          ? {}
          : trimmedDescription === ""
            ? { clear_description: true }
            : { description: trimmedDescription }),
        claimants: claimants(),
        tags: taskTags(tags()),
      }),
    );
    if (saved) {
      setName(name().trim());
      setDescription(trimmedDescription);
      setTags(taskTags(tags()).join(", "));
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

  function revoke(principal: GroupPrincipal) {
    void apply(() =>
      props.commands.command("board_grant_revoke", {
        board: props.board().board,
        principal,
      }),
    ).then((saved) => {
      if (saved && principal.kind === "bot") {
        setClaimants((known) => known.filter((id) => id !== principal.id));
      }
    });
  }

  function addMember(kind: "user" | "bot") {
    const id = kind === "user" ? addUser() : addBot();
    if (id === "") return;
    void apply(() =>
      props.commands.command("board_grant_set", {
        board: props.board().board,
        principal: { kind, id },
        role: "post",
      }),
    ).then((saved) => {
      if (!saved) return;
      if (kind === "user") setAddUser("");
      else setAddBot("");
    });
  }

  function everyoneRole(value: string) {
    if (value === "none") {
      revoke({ kind: "everyone" });
      return;
    }
    if (value === "read" || value === "post") grant({ kind: "everyone" }, value);
  }

  return (
    <DialogShell
      title={t("boards.settings.title")}
      closeLabel={t("common.close")}
      size="md"
      class="board-settings"
      busy={busy()}
      onClose={props.onClose}
      footer={{ cancel: { label: t("common.close"), onClick: props.onClose, disabled: busy() } }}
    >
      <Show when={props.board().archived}>
        <p class="banner banner--info board-settings__note" role="status">
          {t("boards.archivedManage")}
        </p>
      </Show>

      <form class="board-settings__form" onSubmit={(event) => void save(event)}>
        <label class="field">
          <span class="field__label">{t("boards.name")}</span>
          <input
            class="input"
            name="settings_name"
            type="text"
            value={name()}
            disabled={busy()}
            onInput={(event) => setName(event.currentTarget.value)}
          />
        </label>
        <label class="field">
          <span class="field__label">{t("boards.description")}</span>
          <input
            class="input"
            name="settings_description"
            type="text"
            maxlength={280}
            value={description()}
            disabled={busy()}
            placeholder={t("boards.descriptionPlaceholder")}
            onInput={(event) => setDescription(event.currentTarget.value)}
          />
        </label>
        <fieldset class="board-settings__choices">
          <legend class="field__label">{t("boards.claimants")}</legend>
          <span class="field__hint">{t("boards.claimantsHint")}</span>
          <For each={props.bots}>
            {(bot) => (
              <label class="check board-settings__choice">
                <input
                  type="checkbox"
                  checked={claimants().includes(bot.id)}
                  disabled={busy()}
                  onChange={() => void toggleClaimant(bot.id)}
                />
                <span>{botLabel(bot)}</span>
              </label>
            )}
          </For>
        </fieldset>
        <label class="field">
          <span class="field__label">{t("boards.tags")}</span>
          <input
            class="input"
            name="settings_tags"
            type="text"
            value={tags()}
            disabled={busy()}
            placeholder={t("boards.tagsPlaceholder")}
            onInput={(event) => setTags(event.currentTarget.value)}
          />
        </label>
        <div class="board-settings__actions">
          <button class="btn btn--primary" type="submit" disabled={busy() || name().trim() === ""}>
            {busy() ? t("boards.saving") : t("boards.save")}
          </button>
        </div>
      </form>

      <section class="board-settings__grants" aria-label={t("boards.grants")}>
        <h3 class="board-settings__title">{t("boards.grants")}</h3>

        <div class="board-settings__grant board-settings__grant--owner">
          <span class="board-settings__who">{userName(owner())}</span>
          <span class="badge">{t("boards.grants.owner")}</span>
          <span class="badge">{t("group.role.manage")}</span>
        </div>

        <div class="board-settings__grant">
          <span class="board-settings__who">{t("boards.grants.everyone")}</span>
          <select
            class="input board-settings__role"
            aria-label={t("boards.grants.roleFor", { name: t("boards.grants.everyone") })}
            value={props.board().everyone ?? "none"}
            disabled={busy()}
            onChange={(event) => everyoneRole(event.currentTarget.value)}
          >
            <option value="none">{t("boards.grants.noneRole")}</option>
            <option value="read">{t("group.role.read")}</option>
            <option value="post">{t("group.role.post")}</option>
          </select>
          <span class="field__hint board-settings__hint">{t("boards.grants.everyoneHint")}</span>
        </div>

        <For each={userMembers()}>
          {(member) => (
            <div class="board-settings__grant">
              <span class="board-settings__who">{userName(member.member.id)}</span>
              <select
                class="input board-settings__role"
                aria-label={t("boards.grants.roleFor", { name: userName(member.member.id) })}
                value={member.role ?? "read"}
                disabled={busy()}
                onChange={(event) => {
                  const role = event.currentTarget.value;
                  if (role === "read" || role === "post" || role === "manage") {
                    grant({ kind: "user", id: member.member.id }, role);
                  }
                }}
              >
                <For each={ROLES}>
                  {(role) => <option value={role}>{t(`group.role.${role}`)}</option>}
                </For>
              </select>
              <button
                class="btn btn--quiet board-settings__remove"
                type="button"
                aria-label={t("boards.grants.remove", { name: userName(member.member.id) })}
                disabled={busy()}
                onClick={() => revoke({ kind: "user", id: member.member.id })}
              >
                {t("boards.grants.removeShort")}
              </button>
            </div>
          )}
        </For>

        <For each={botMembers()}>
          {(member) => (
            <div class="board-settings__grant">
              <span class="board-settings__who">{botName(member.member.id)}</span>
              <span class="badge">{t("group.role.post")}</span>
              <button
                class="btn btn--quiet board-settings__remove"
                type="button"
                aria-label={t("boards.grants.remove", { name: botName(member.member.id) })}
                disabled={busy()}
                onClick={() => revoke({ kind: "bot", id: member.member.id })}
              >
                {t("boards.grants.removeShort")}
              </button>
            </div>
          )}
        </For>

        <Show when={userMembers().length === 0 && botMembers().length === 0}>
          <p class="field__hint">{t("boards.grants.none")}</p>
        </Show>

        <div class="board-settings__add">
          <label class="field board-settings__pick">
            <span class="field__label">{t("boards.grants.addUser")}</span>
            <select
              class="input"
              value={addUser()}
              disabled={busy()}
              onChange={(event) => setAddUser(event.currentTarget.value)}
            >
              <option value="">{t("boards.grants.chooseUser")}</option>
              <For each={grantableUsers()}>
                {(user) => <option value={user.id}>{user.display_name}</option>}
              </For>
            </select>
          </label>
          <button
            class="btn btn--quiet"
            type="button"
            aria-label={t("boards.grants.addUser")}
            disabled={busy() || addUser() === ""}
            onClick={() => addMember("user")}
          >
            {t("boards.grants.add")}
          </button>
        </div>
        <div class="board-settings__add">
          <label class="field board-settings__pick">
            <span class="field__label">{t("boards.grants.addBot")}</span>
            <select
              class="input"
              value={addBot()}
              disabled={busy()}
              onChange={(event) => setAddBot(event.currentTarget.value)}
            >
              <option value="">{t("boards.grants.chooseBot")}</option>
              <For each={grantableBots()}>
                {(bot) => <option value={bot.id}>{botLabel(bot)}</option>}
              </For>
            </select>
          </label>
          <button
            class="btn btn--quiet"
            type="button"
            aria-label={t("boards.grants.addBot")}
            disabled={busy() || addBot() === ""}
            onClick={() => addMember("bot")}
          >
            {t("boards.grants.add")}
          </button>
        </div>
      </section>

      <Show when={error()}>
        {(said) => (
          <p class="field__error" role="alert">
            {said()}
          </p>
        )}
      </Show>
      <Show when={localBotInvolved() && boardShared()}>
        <p class="field__hint" data-local-bot-note>
          {t("collaboration.localBotNote")}
        </p>
      </Show>
    </DialogShell>
  );
}
