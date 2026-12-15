import { createSignal, For, onSettled, Show } from "solid-js";
import type { Account, Bot, Commands, Computer, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName, botHomeIsLocal } from "@/shared/lib/computerIdentity";
import { taskTags } from "@/shared/lib/domain";
import DialogShell from "@/shared/ui/DialogShell";
import { boardCommandError } from "../model/errors";

interface BoardFormSheetProps {
  account: Account;
  bots: Bot[];
  users: User[];
  computers: Computer[];
  commands: Commands;
  onClose: () => void;
  onCreated: (board: string) => void;
}

// The create Board form: a name, the Users and Bots who join with Post, the
// Bots that may claim Tasks, its labels, and whether every User can read it.
export default function BoardFormSheet(props: BoardFormSheetProps) {
  const [name, setName] = createSignal("");
  const [description, setDescription] = createSignal("");
  const [users, setUsers] = createSignal<string[]>([]);
  const [bots, setBots] = createSignal<string[]>([]);
  const [claimants, setClaimants] = createSignal<string[]>([]);
  const [tags, setTags] = createSignal("");
  const [shared, setShared] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let input: HTMLInputElement | undefined;
  onSettled(() => input?.focus());

  const people = () => props.users.filter((known) => known.id !== props.account.id);
  // The sheet names Bots without their Computers, so same-named Bots are told
  // apart by ID tail.
  const botLabel = (bot: Bot) => botDisplayName(bot, props.bots, []);
  // A Local Bot joining a Board with other people or Everyone access gets one
  // gentle note: its machine does not run their requests on its own.
  const localBotSelected = () =>
    bots().some((id) => {
      const known = props.bots.find((bot) => bot.id === id);
      return known !== undefined && botHomeIsLocal(known, props.computers);
    });
  const sharedWithOthers = () => shared() || users().length > 0;

  function toggle(list: () => string[], set: (next: string[]) => void, id: string) {
    set(list().includes(id) ? list().filter((known) => known !== id) : [...list(), id]);
  }

  // A claimant claims ready Tasks, so naming one also grants it Post. Removing
  // its Grant removes the claim too.
  function toggleClaimant(id: string) {
    if (claimants().includes(id)) {
      setClaimants(claimants().filter((known) => known !== id));
      return;
    }
    setClaimants([...claimants(), id]);
    if (!bots().includes(id)) setBots([...bots(), id]);
  }

  function toggleBot(id: string) {
    const granted = bots().includes(id);
    toggle(bots, setBots, id);
    // Removing a Bot's grant removes its claim too: a claimant that is not a
    // member never schedules anything.
    if (granted) setClaimants(claimants().filter((known) => known !== id));
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy() || name().trim() === "") return;
    setBusy(true);
    setError(null);
    try {
      const result = await props.commands.command("board_create", {
        name: name().trim(),
        ...(description().trim() === "" ? {} : { description: description().trim() }),
        users: users(),
        bots: bots(),
        claimants: claimants(),
        tags: taskTags(tags()),
        public: shared(),
      });
      props.onCreated(result.board);
    } catch (reason) {
      setError(boardCommandError(reason));
      setBusy(false);
    }
  }

  return (
    <DialogShell
      title={t("boards.new")}
      closeLabel={t("boards.close")}
      size="md"
      class="board-form"
      busy={busy()}
      onClose={props.onClose}
      onSubmit={(event) => void submit(event)}
      footer={{
        cancel: { label: t("common.cancel"), onClick: props.onClose, disabled: busy() },
        confirm: {
          label: busy() ? t("boards.creating") : t("boards.create"),
          disabled: busy() || name().trim() === "",
        },
      }}
    >
      <label class="field">
        <span class="field__label">{t("boards.name")}</span>
        <input
          class="input"
          ref={input}
          name="board_name"
          type="text"
          required
          value={name()}
          onInput={(event) => setName(event.currentTarget.value)}
        />
      </label>

      <label class="field">
        <span class="field__label">{t("boards.description")}</span>
        <input
          class="input"
          name="board_description"
          type="text"
          maxlength={280}
          value={description()}
          placeholder={t("boards.descriptionPlaceholder")}
          onInput={(event) => setDescription(event.currentTarget.value)}
        />
      </label>

      <fieldset class="board-form__choices">
        <legend class="field__label">{t("boards.form.users")}</legend>
        <span class="field__hint">{t("boards.form.usersHint")}</span>
        <For each={people()}>
          {(user) => (
            <label class="check board-form__choice">
              <input
                type="checkbox"
                name={`board_user_${user.id}`}
                checked={users().includes(user.id)}
                onChange={() => toggle(users, setUsers, user.id)}
              />
              <span>{user.display_name}</span>
            </label>
          )}
        </For>
      </fieldset>

      <fieldset class="board-form__choices">
        <legend class="field__label">{t("boards.form.bots")}</legend>
        <span class="field__hint">{t("boards.form.botsHint")}</span>
        <For each={props.bots}>
          {(bot) => (
            <label class="check board-form__choice">
              <input
                type="checkbox"
                name={`board_bot_${bot.id}`}
                checked={bots().includes(bot.id)}
                onChange={() => toggleBot(bot.id)}
              />
              <span>{botLabel(bot)}</span>
            </label>
          )}
        </For>
      </fieldset>
      <Show when={localBotSelected() && sharedWithOthers()}>
        <p class="field__hint" data-local-bot-note>
          {t("collaboration.localBotNote")}
        </p>
      </Show>

      <fieldset class="board-form__choices">
        <legend class="field__label">{t("boards.claimants")}</legend>
        <span class="field__hint">{t("boards.claimantsHint")}</span>
        <Show
          when={props.bots.length > 0}
          fallback={<p class="field__hint">{t("boards.form.noBots")}</p>}
        >
          <For each={props.bots}>
            {(bot) => (
              <label class="check board-form__choice">
                <input
                  type="checkbox"
                  name={`board_claimant_${bot.id}`}
                  checked={claimants().includes(bot.id)}
                  onChange={() => toggleClaimant(bot.id)}
                />
                <span>{botLabel(bot)}</span>
              </label>
            )}
          </For>
        </Show>
      </fieldset>

      <label class="field">
        <span class="field__label">{t("boards.tags")}</span>
        <input
          class="input"
          name="board_tags"
          type="text"
          value={tags()}
          placeholder={t("boards.tagsPlaceholder")}
          onInput={(event) => setTags(event.currentTarget.value)}
        />
        <span class="field__hint">{t("boards.tagsHint")}</span>
      </label>

      <label class="check board-form__choice">
        <input
          type="checkbox"
          name="board_public"
          checked={shared()}
          onChange={() => setShared(!shared())}
        />
        <span>
          {t("boards.form.public")}
          <span class="field__hint">{t("boards.form.publicHint")}</span>
        </span>
      </label>

      <Show when={error()}>
        {(said) => (
          <p class="field__error" role="alert">
            {said()}
          </p>
        )}
      </Show>
    </DialogShell>
  );
}
