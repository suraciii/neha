import { createSignal, For, onSettled, Show } from "solid-js";
import type { Account, Bot, Commands, Computer, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botDisplayName, botHomeIsLocal } from "@/shared/lib/computers";
import { taskTags } from "@/shared/lib/domain";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input } from "@/shared/ui/Field";
import { boardCommandError } from "../model/errors";

interface BoardFormSheetProps {
  account: Account;
  // A one-person Local Deployment has no other people to add or open the
  // Board to, so its form keeps the name, labels, Bots, and claimants only.
  soloLocal?: boolean;
  bots: Bot[];
  users: User[];
  computers: Computer[];
  commands: Commands;
  // Optional navigation to a Bot's memory or model settings.
  onOpenBotMemory?: (botId: string) => void;
  onOpenBotModel?: (botId: string) => void;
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
  const solo = () => props.soloLocal === true;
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
  const sharedMemoryBots = () => {
    if (solo() || !sharedWithOthers()) return [];
    return bots()
      .map((id) => props.bots.find((bot) => bot.id === id))
      .filter(
        (known): known is Bot =>
          known !== undefined &&
          known.owner === props.account.id &&
          known.primary !== true &&
          (known.owner_memory_count ?? 0) > 0,
      );
  };
  const sharedPersonalModelBots = () => {
    if (solo() || !sharedWithOthers()) return [];
    return bots()
      .map((id) => props.bots.find((bot) => bot.id === id))
      .filter(
        (known): known is Bot =>
          known !== undefined &&
          known.owner === props.account.id &&
          known.uses_personal_model === true,
      );
  };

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
        users: solo() ? [] : users(),
        bots: bots(),
        claimants: claimants(),
        tags: taskTags(tags()),
        public: solo() ? false : shared(),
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
      <Field label={t("boards.name")}>
        <Input
          ref={(element) => {
            input = element;
          }}
          name="board_name"
          required
          value={name()}
          onInput={(event) => setName(event.currentTarget.value)}
        />
      </Field>

      <Field label={t("boards.description")}>
        <Input
          name="board_description"
          maxlength={280}
          value={description()}
          placeholder={t("boards.descriptionPlaceholder")}
          onInput={(event) => setDescription(event.currentTarget.value)}
        />
      </Field>

      <Show when={!solo()}>
        <fieldset class="board-form__choices">
          <legend class="field__label">{t("boards.form.users")}</legend>
          <span class="field__hint">{t("boards.form.usersHint")}</span>
          <For each={people()}>
            {(user) => (
              <Checkbox
                class="board-form__choice"
                name={`board_user_${user.id}`}
                checked={users().includes(user.id)}
                onChange={() => toggle(users, setUsers, user.id)}
              >
                <span>{user.display_name}</span>
              </Checkbox>
            )}
          </For>
        </fieldset>
      </Show>

      <fieldset class="board-form__choices">
        <legend class="field__label">{t("boards.form.bots")}</legend>
        <span class="field__hint">{t("boards.form.botsHint")}</span>
        <For each={props.bots}>
          {(bot) => (
            <Checkbox
              class="board-form__choice"
              name={`board_bot_${bot.id}`}
              checked={bots().includes(bot.id)}
              onChange={() => toggleBot(bot.id)}
            >
              <span>{botLabel(bot)}</span>
            </Checkbox>
          )}
        </For>
      </fieldset>
      <Show when={!solo() && localBotSelected() && sharedWithOthers()}>
        <p class="field__hint" data-local-bot-note>
          {t("collaboration.localBotNote")}
        </p>
      </Show>
      <Show when={!solo()}>
        <For each={sharedMemoryBots()}>
          {(known) => (
            <p class="field__hint" data-shared-memory-note data-bot-id={known.id}>
              <Show when={sharedMemoryBots().length > 1}>
                <strong>{botLabel(known)}: </strong>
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
                <strong>{botLabel(known)}: </strong>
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

      <fieldset class="board-form__choices">
        <legend class="field__label">{t("boards.claimants")}</legend>
        <span class="field__hint">{t("boards.claimantsHint")}</span>
        <Show
          when={props.bots.length > 0}
          fallback={<p class="field__hint">{t("boards.form.noBots")}</p>}
        >
          <For each={props.bots}>
            {(bot) => (
              <Checkbox
                class="board-form__choice"
                name={`board_claimant_${bot.id}`}
                checked={claimants().includes(bot.id)}
                onChange={() => toggleClaimant(bot.id)}
              >
                <span>{botLabel(bot)}</span>
              </Checkbox>
            )}
          </For>
        </Show>
      </fieldset>

      <Field label={t("boards.tags")} hint={t("boards.tagsHint")}>
        <Input
          name="board_tags"
          value={tags()}
          placeholder={t("boards.tagsPlaceholder")}
          onInput={(event) => setTags(event.currentTarget.value)}
        />
      </Field>

      <Show when={!solo()}>
        <Checkbox
          class="board-form__choice"
          name="board_public"
          checked={shared()}
          onChange={(checked) => setShared(checked)}
        >
          <span>
            {t("boards.form.public")}
            <span class="field__hint">{t("boards.form.publicHint")}</span>
          </span>
        </Checkbox>
      </Show>

      <Show when={error()}>{(said) => <Banner tone="error">{said()}</Banner>}</Show>
    </DialogShell>
  );
}
