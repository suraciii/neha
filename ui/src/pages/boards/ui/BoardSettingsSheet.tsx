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
import { botDisplayName, botHomeIsLocal } from "@/shared/lib/computerIdentity";
import { createCopyFeedback } from "@/shared/lib/copyFeedback";
import { canManageBoard, taskTags } from "@/shared/lib/domain";
import { freshRequestId } from "@/shared/lib/uuid";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input, Select } from "@/shared/ui/Field";
import InlineConfirm from "@/shared/ui/InlineConfirm";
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
  // Seed editable fields once when the sheet opens so member grant refreshes do
  // not overwrite unsaved edits to the Board's name, description, or labels.
  const initial = untrack(() => props.board());
  const [name, setName] = createSignal(initial.name);
  const [description, setDescription] = createSignal(initial.description ?? "");
  const [claimants, setClaimants] = createSignal<string[]>([...initial.claimants]);
  const [pendingClaimant, setPendingClaimant] = createSignal<string | null>(null);
  const [tags, setTags] = createSignal(initial.tags.join(", "));
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [addUser, setAddUser] = createSignal("");
  const [addBot, setAddBot] = createSignal("");
  // One Grant row asks for confirmation at a time; Cancel or a successful
  // revoke closes it.
  const [revokeArmed, setRevokeArmed] = createSignal<string | null>(null);
  // The invite link is fetched and copied in one gesture; its URL never enters
  // the sheet's text.
  const [inviting, setInviting] = createSignal(false);
  const [inviteError, setInviteError] = createSignal<string | null>(null);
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
  const userName = (id: string) => props.users.find((known) => known.id === id)?.display_name ?? id;
  // The sheet names Bots without their Computers, so same-named Bots are told
  // apart by ID tail.
  const botLabel = (known: Bot) => botDisplayName(known, props.bots, []);
  const botName = (id: string) => {
    const known = props.bots.find((bot) => bot.id === id);
    return known ? botLabel(known) : id;
  };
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
      setPendingClaimant(id);
      try {
        const granted = await apply(() =>
          props.commands.command("board_grant_set", {
            board: props.board().board,
            principal: { kind: "bot", id },
            role: "post",
          }),
        );
        if (!granted) return;
      } finally {
        setPendingClaimant(null);
      }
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

  async function copyInvite(): Promise<void> {
    const board = props.board();
    if (inviting() || !canShareOutside()) return;
    setInviting(true);
    setInviteError(null);
    try {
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
      const outcome = await inviteCopy.copy(url);
      if (outcome === "failed") setInviteError(t("settings.invite.copyFailed"));
    } catch {
      setInviteError(t("settings.invite.createFailed"));
    } finally {
      setInviting(false);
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
    }
  }

  function revokeKey(principal: GroupPrincipal): string {
    return principal.kind === "everyone" ? "everyone" : `${principal.kind}:${principal.id}`;
  }

  function revokeConfirm(name: string, principal: GroupPrincipal) {
    const key = revokeKey(principal);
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
        <Banner tone="info" class="board-settings__note">
          {t("boards.archivedManage")}
        </Banner>
      </Show>

      <form class="board-settings__form" onSubmit={(event) => void save(event)}>
        <Field label={t("boards.name")}>
          <Input
            name="settings_name"
            value={name()}
            disabled={busy()}
            onInput={(event) => setName(event.currentTarget.value)}
          />
        </Field>
        <Field label={t("boards.description")}>
          <Input
            name="settings_description"
            maxlength={280}
            value={description()}
            disabled={busy()}
            placeholder={t("boards.descriptionPlaceholder")}
            onInput={(event) => setDescription(event.currentTarget.value)}
          />
        </Field>
        <fieldset class="board-settings__choices">
          <legend class="field__label">{t("boards.claimants")}</legend>
          <span class="field__hint">{t("boards.claimantsHint")}</span>
          <For each={props.bots}>
            {(bot) => (
              <Checkbox
                class="board-settings__choice"
                checked={claimants().includes(bot.id) || pendingClaimant() === bot.id}
                disabled={busy()}
                onChange={() => void toggleClaimant(bot.id)}
              >
                <span>{botLabel(bot)}</span>
              </Checkbox>
            )}
          </For>
        </fieldset>
        <Field label={t("boards.tags")}>
          <Input
            name="settings_tags"
            value={tags()}
            disabled={busy()}
            placeholder={t("boards.tagsPlaceholder")}
            onInput={(event) => setTags(event.currentTarget.value)}
          />
        </Field>
        <div class="board-settings__actions">
          <Button variant="primary" type="submit" disabled={busy() || name().trim() === ""}>
            {busy() ? t("boards.saving") : t("boards.save")}
          </Button>
        </div>
      </form>

      <Show when={canShareOutside()}>
        <div class="board-settings__invite">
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

      <section
        class="board-settings__grants"
        aria-label={props.soloLocal ? t("group.members.bots") : t("boards.grants")}
      >
        <h3 class="board-settings__title">
          {props.soloLocal ? t("group.members.bots") : t("boards.grants")}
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
              disabled={busy()}
              onChange={(event) => everyoneRole(event.currentTarget.value)}
            >
              <option value="none">{t("boards.grants.noneRole")}</option>
              <option value="read">{t("group.role.read")}</option>
              <option value="post">{t("group.role.post")}</option>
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
                disabled={busy()}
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
              disabled={busy() || addUser() === ""}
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
              disabled={busy()}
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
            disabled={busy() || addBot() === ""}
            onClick={() => addMember("bot")}
          >
            {t("boards.grants.add")}
          </Button>
        </div>
      </section>

      <Show when={error()}>{(said) => <Banner tone="error">{said()}</Banner>}</Show>
      <Show when={!props.soloLocal && localBotInvolved() && boardShared()}>
        <p class="field__hint" data-local-bot-note>
          {t("collaboration.localBotNote")}
        </p>
      </Show>
    </DialogShell>
  );
}
