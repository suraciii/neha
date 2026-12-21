import { createSignal, For, onSettled, Show } from "solid-js";
import type {
  Account,
  Bot,
  ChatStatus,
  Computer,
  Group,
  PlanProgress,
  Preview,
  User,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { botHomeIsLocal } from "@/shared/lib/computers";
import { failureCodeOf, failureKey } from "@/shared/lib/errors";
import { plainPreview, timeOfDay } from "@/shared/lib/format";
import Avatar from "@/shared/ui/Avatar";
import Badge from "@/shared/ui/Badge";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DialogShell from "@/shared/ui/DialogShell";
import MemberPictures from "@/shared/ui/MemberPictures";

interface GroupRowProps {
  group: Group;
  account: Account;
  // A one-person Local Deployment has no other people to share a Group with,
  // so its Public badge never appears.
  soloLocal?: boolean;
  bots: Bot[];
  users: User[];
  active: boolean;
  status: ChatStatus;
  progress?: PlanProgress;
  preview?: Preview;
  unread: boolean;
  waitingOn: string | null | undefined;
  collapsed?: boolean;
  onOpen: () => void;
}

export function GroupRow(props: GroupRowProps) {
  const state = (): "waiting" | "working" | "unread" | null =>
    props.status === "waiting" ||
    (props.group.background ?? []).some((item) => item.status === "waiting") ||
    // The authoritative attention entry names this Group even when its status
    // list has not caught up; the row still says why it waits.
    props.waitingOn !== undefined
      ? "waiting"
      : props.status === "working"
        ? "working"
        : props.unread
          ? "unread"
          : null;
  const userName = (id: string) =>
    props.users.find((known) => known.id === id)?.display_name ?? t("group.member");
  const stateLabel = () => {
    const current = state();
    if (current === "waiting") {
      if (props.waitingOn === props.account.id) return t("group.waiting.you");
      if (props.waitingOn) return t("group.waiting.other", { name: userName(props.waitingOn) });
      return t("group.waiting.another");
    }
    if (current === "unread") return t("roster.unread");
    if (current === "working") {
      const progress = props.progress;
      return progress && progress.done > 0
        ? t("chat.working.plan", { done: progress.done, total: progress.total })
        : t("chat.working");
    }
    return "";
  };
  const backgroundLabel = () => {
    const count = props.group.background?.length ?? 0;
    if (count === 0) return "";
    return t(count === 1 ? "chat.background.count.one" : "chat.background.count.other", {
      count,
    });
  };
  const preview = () => {
    const recorded = props.preview;
    if (recorded && "text" in recorded) {
      if (recorded.text) {
        if (locale() === "zh-CN") {
          const code = failureCodeOf(undefined, recorded.text);
          if (code !== null) return plainPreview(t(failureKey(code)));
        }
        return plainPreview(recorded.text);
      }
      if (recorded.card) return t("roster.app");
      if (recorded.file) return t("roster.file");
      return t("group.empty.preview");
    }
    if (recorded && "error" in recorded) return t("group.open");
    return t("group.empty.preview");
  };
  const time = () => {
    const recorded = props.preview;
    return recorded && "text" in recorded && recorded.at ? timeOfDay(recorded.at) : null;
  };

  return (
    <button
      class={`roster__row roster__row--group${props.active ? " is-active" : ""}`}
      type="button"
      aria-current={props.active ? "page" : undefined}
      title={props.collapsed ? props.group.name : undefined}
      onClick={props.onOpen}
      data-group-row={props.group.id}
    >
      <span class="roster__avatar">
        <MemberPictures group={props.group} bots={props.bots} users={props.users} />
      </span>
      <span class="roster__text">
        <span class="roster__top">
          <span class="roster__name">{props.group.name}</span>
          <Show when={!props.soloLocal && props.group.everyone}>
            <Badge class="roster__badge">{t("group.public")}</Badge>
          </Show>
          <Show when={time()}>{(at) => <span class="roster__time">{at()}</span>}</Show>
        </span>
        <Show
          when={state() !== null}
          fallback={
            backgroundLabel() ? (
              <span class="roster__preview">{backgroundLabel()}</span>
            ) : (
              <span class="roster__preview">{preview()}</span>
            )
          }
        >
          <span class={`roster__state roster__state--${state()}`}>{stateLabel()}</span>
        </Show>
      </span>
    </button>
  );
}

interface NewGroupSheetProps {
  account: Account;
  // A one-person Local Deployment has no other people to add or open the
  // Group to, so its form keeps the name, description, and Bots only.
  soloLocal?: boolean;
  users: User[];
  bots: Bot[];
  computers: Computer[];
  onCreate: (
    name: string,
    users: string[],
    bots: string[],
    isPublic: boolean,
    description?: string,
  ) => Promise<string | null>;
  // Optional navigation to a Bot's memory or model settings.
  onOpenBotMemory?: (botId: string) => void;
  onOpenBotModel?: (botId: string) => void;
  onClose: () => void;
}

// Naming a Group and choosing its first members. The creator is always a member;
// the sheet offers the other Users and every Bot the caller may use.
export function NewGroupSheet(props: NewGroupSheetProps) {
  const [name, setName] = createSignal("");
  const [description, setDescription] = createSignal("");
  const [users, setUsers] = createSignal<string[]>([]);
  const [bots, setBots] = createSignal<string[]>([]);
  const [isPublic, setIsPublic] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let input: HTMLInputElement | undefined;
  const otherUsers = () => props.users.filter((known) => known.id !== props.account.id);
  const solo = () => props.soloLocal === true;
  const localBotSelected = () =>
    bots().some((id) => {
      const known = props.bots.find((bot) => bot.id === id);
      return known !== undefined && botHomeIsLocal(known, props.computers);
    });
  const sharedWithOthers = () => isPublic() || users().length > 0;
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

  onSettled(() => input?.focus());

  function toggle(id: string, selected: string[], set: (next: string[]) => void) {
    set(selected.includes(id) ? selected.filter((known) => known !== id) : [...selected, id]);
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (busy() || name().trim() === "") return;
    setBusy(true);
    setError(null);
    const refused = await props.onCreate(
      name().trim(),
      solo() ? [] : users(),
      bots(),
      solo() ? false : isPublic(),
      description().trim() === "" ? undefined : description().trim(),
    );
    setBusy(false);
    if (refused === null) props.onClose();
    else setError(refused);
  }

  return (
    <DialogShell
      title={t("group.new.title")}
      closeLabel={t("group.new.close")}
      size="md"
      class="group-sheet"
      busy={busy()}
      onClose={props.onClose}
      onSubmit={(event) => void submit(event)}
      footer={{
        cancel: { label: t("common.cancel"), onClick: props.onClose, disabled: busy() },
        confirm: {
          label: busy() ? t("group.new.creating") : t("group.new.create"),
          disabled: busy() || name().trim() === "",
        },
      }}
    >
      <label class="field">
        <span class="field__label">{t("group.new.name")}</span>
        <input
          class="input"
          ref={input}
          name="group_name"
          type="text"
          value={name()}
          placeholder={t("group.new.nameHint")}
          onInput={(event) => setName(event.currentTarget.value)}
        />
      </label>
      <label class="field">
        <span class="field__label">{t("group.new.description")}</span>
        <input
          class="input"
          type="text"
          name="group_description"
          maxlength={280}
          value={description()}
          placeholder={t("group.new.descriptionPlaceholder")}
          onInput={(event) => setDescription(event.currentTarget.value)}
        />
      </label>
      <Show when={!solo()}>
        <Checkbox
          class="group-sheet__choice"
          checked={isPublic()}
          onChange={(checked) => setIsPublic(checked)}
        >
          <span>{t("group.new.public")}</span>
        </Checkbox>
      </Show>
      <Show when={!solo() && otherUsers().length > 0}>
        <fieldset class="group-sheet__members">
          <legend class="group-sheet__legend">{t("group.new.users")}</legend>
          <For each={otherUsers()}>
            {(user) => (
              <Checkbox
                class="group-sheet__choice"
                checked={users().includes(user.id)}
                onChange={() => toggle(user.id, users(), setUsers)}
              >
                <Avatar name={user.display_name} small />
                <span>{user.display_name}</span>
              </Checkbox>
            )}
          </For>
        </fieldset>
      </Show>
      <fieldset class="group-sheet__members">
        <legend class="group-sheet__legend">{t("group.new.bots")}</legend>
        <For each={props.bots}>
          {(bot) => (
            <Checkbox
              class="group-sheet__choice"
              checked={bots().includes(bot.id)}
              onChange={() => toggle(bot.id, bots(), setBots)}
            >
              <BotAvatar name={bot.name} picture={bot.picture} />
              <span>{bot.name}</span>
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
                <strong>{known.name}: </strong>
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
                <strong>{known.name}: </strong>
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
          <p class="roster__form-error" role="alert">
            {said()}
          </p>
        )}
      </Show>
    </DialogShell>
  );
}
