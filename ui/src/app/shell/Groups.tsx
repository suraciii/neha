import { createSignal, For, onSettled, Show } from "solid-js";
import { BotAvatar, MemberPictures } from "@/entities/bot";
import type {
  Account,
  Author,
  Bot,
  ChatStatus,
  Computer,
  Group,
  Preview,
  RelevantPreview,
  User,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import type { WorkProgressCount } from "@/shared/lib/chat";
import { botHomeIsLocal } from "@/shared/lib/computers";
import {
  type ConversationWaitingSummary,
  type GroupWaiting,
  waitingKindActionLabel,
  waitingSummaryLabel,
} from "@/shared/lib/domain";
import { localizedFailureCopy } from "@/shared/lib/errors";
import { plainPreview, timeOfDay } from "@/shared/lib/format";
import Avatar from "@/shared/ui/Avatar";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import "./Groups.css";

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
  // Offline or disconnected long enough that background work must not claim
  // live progress.
  connectionUncertain?: boolean;
  progress?: WorkProgressCount;
  preview?: Preview;
  relevantPreview?: RelevantPreview;
  hasMention?: boolean;
  muted?: boolean;
  unread: boolean;
  waiting?: GroupWaiting | null;
  // The unified waiting summary across hard waits, summons, and Task requests.
  waitingSummary?: ConversationWaitingSummary | null;
  collapsed?: boolean;
  // A phone moves the row's time and status dot to the trailing column.
  mobile?: boolean;
  // Unfinished composer text, shown under Waiting in the preview priority.
  draft?: string;
  onOpen: () => void;
  // The roster's row interactions: click, right-click, keyboard menu key, and
  // touch long press. A caller that hands none keeps the plain row.
  triggers?: GroupRowTriggers;
}

export interface GroupRowTriggers {
  onClick?: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
  onMouseDown?: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
  onPointerDown?: (event: PointerEvent & { currentTarget: HTMLButtonElement }) => void;
  onPointerMove?: (event: PointerEvent & { currentTarget: HTMLButtonElement }) => void;
  onPointerUp?: (event: PointerEvent & { currentTarget: HTMLButtonElement }) => void;
  onPointerCancel?: (event: PointerEvent & { currentTarget: HTMLButtonElement }) => void;
  onPointerLeave?: (event: PointerEvent & { currentTarget: HTMLButtonElement }) => void;
  onContextMenu?: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
  onKeyDown?: (event: KeyboardEvent & { currentTarget: HTMLButtonElement }) => void;
}

export function GroupRow(props: GroupRowProps) {
  const statusState = (): "waiting" | "working" | null =>
    (props.waitingSummary?.count ?? 0) > 0 || props.waiting
      ? "waiting"
      : props.status === "working"
        ? "working"
        : null;
  const dotKind = (): "waiting" | "danger" | "unread" | null => {
    if (props.muted) return null;
    if (props.waitingSummary?.tone === "bad") return "danger";
    if (statusState() === "waiting") return "waiting";
    return props.unread ? "unread" : null;
  };
  const userName = (id: string) =>
    props.users.find((known) => known.id === id)?.display_name ?? t("group.member");
  const authorName = (author: Author) =>
    author.kind === "bot"
      ? (props.bots.find((bot) => bot.id === author.id)?.name ?? t("group.member"))
      : userName(author.id);
  const stateLabel = () => {
    const current = statusState();
    if (current === "waiting") {
      if (props.waitingSummary) return waitingSummaryLabel(props.waitingSummary);
      const waiting = props.waiting;
      if (!waiting) return "";
      return waiting.count === 1
        ? waitingKindActionLabel(waiting.primaryKind)
        : t("group.waiting.many", { count: waiting.count });
    }
    if (current === "working") {
      const progress = props.progress;
      return progress && progress.done > 0
        ? t("chat.working.plan", { done: progress.done, total: progress.total })
        : t("chat.working");
    }
    return "";
  };
  const backgroundLabel = () => {
    if (props.connectionUncertain === true) return "";
    if ((props.group.background?.length ?? 0) === 0) return "";
    return t("chat.working");
  };
  const draft = () => props.draft?.trim() ?? "";
  const viewerIsAdmin = () => props.account.role === "owner" || props.account.role === "admin";
  const preview = () => {
    const relevant = props.unread ? props.relevantPreview : undefined;
    if (relevant) {
      const prefix = `${authorName(relevant.author)}: `;
      if (relevant.text) {
        const copy = localizedFailureCopy(relevant.text, undefined, locale(), viewerIsAdmin());
        const text = copy === null ? relevant.text : t(copy.key, copy.params);
        return `${prefix}${plainPreview(text)}`;
      }
      if (relevant.card) return `${prefix}${t("roster.app")}`;
      if (relevant.file) return `${prefix}${t("roster.file")}`;
    }
    const recorded = props.preview;
    if (recorded && "text" in recorded) {
      if (recorded.text) {
        const copy = localizedFailureCopy(recorded.text, undefined, locale(), viewerIsAdmin());
        return plainPreview(copy === null ? recorded.text : t(copy.key, copy.params));
      }
      if (recorded.card) return t("roster.app");
      if (recorded.file) return t("roster.file");
      return t("group.empty.preview");
    }
    if (recorded && "error" in recorded) return t("group.open");
    return t("group.empty.preview");
  };
  const time = () => {
    const relevant = props.unread ? props.relevantPreview : undefined;
    if (relevant?.at) return timeOfDay(relevant.at);
    const recorded = props.preview;
    return recorded && "text" in recorded && recorded.at ? timeOfDay(recorded.at) : null;
  };
  const [rowEl, setRowEl] = createSignal<HTMLButtonElement>();
  const collapsedTitle = () => (props.collapsed ? props.group.name : undefined);
  const tip = useTooltip({
    content: collapsedTitle,
    anchor: rowEl,
    disabled: () => !props.collapsed,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={setRowEl}
        class={`roster__row roster__row--group${props.active ? " is-active" : ""}${props.unread && statusState() !== "waiting" ? " is-unread" : ""}${statusState() === "waiting" ? " is-waiting" : ""}${props.muted ? " is-muted" : ""}`}
        type="button"
        aria-current={props.active ? "page" : undefined}
        aria-keyshortcuts="ContextMenu Shift+F10"
        data-unread={props.unread ? "true" : undefined}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={(event) => {
          if (props.triggers?.onClick) props.triggers.onClick(event);
          else props.onOpen();
        }}
        onMouseDown={(event) => props.triggers?.onMouseDown?.(event)}
        onPointerDown={(event) => {
          tip.onPointerDown();
          props.triggers?.onPointerDown?.(event);
        }}
        onPointerMove={(event) => props.triggers?.onPointerMove?.(event)}
        onPointerUp={(event) => props.triggers?.onPointerUp?.(event)}
        onPointerCancel={(event) => props.triggers?.onPointerCancel?.(event)}
        onPointerLeave={(event) => props.triggers?.onPointerLeave?.(event)}
        onContextMenu={(event) => props.triggers?.onContextMenu?.(event)}
        onKeyDown={(event) => props.triggers?.onKeyDown?.(event)}
        data-group-row={props.group.id}
      >
        <span class="roster__avatar">
          <MemberPictures group={props.group} bots={props.bots} users={props.users} />
          <Show when={!props.mobile && dotKind()}>
            {(kind) => (
              <span
                class={`roster__dot roster__dot--${kind()}`}
                data-roster-dot={kind()}
                aria-hidden="true"
              />
            )}
          </Show>
        </span>
        <span class="roster__text">
          <span class="roster__top">
            <span class="roster__name">{props.group.name}</span>
            <Show when={props.muted}>
              <span
                class="roster__muted-icon"
                data-roster-muted="true"
                role="img"
                aria-label={t("roster.mutedLabel")}
              >
                <Icon name="bell-off" size="xs" />
              </span>
            </Show>
            <Show when={props.group.archived === true}>
              <Badge class="roster__badge">{t("group.archived.label")}</Badge>
            </Show>
            <Show when={!props.soloLocal && props.group.everyone}>
              <Badge class="roster__badge">{t("group.public")}</Badge>
            </Show>
            <Show when={!props.mobile}>
              <Show when={time()}>{(at) => <span class="roster__time">{at()}</span>}</Show>
            </Show>
          </span>
          <Show
            when={statusState() === "waiting"}
            fallback={
              <Show
                when={draft() !== ""}
                fallback={
                  <Show
                    when={statusState() === "working"}
                    fallback={
                      <Show
                        when={backgroundLabel()}
                        fallback={
                          <span class="roster__preview">
                            <Show when={props.unread && props.hasMention}>
                              <span class="roster__mention">@</span>
                            </Show>
                            {preview()}
                          </span>
                        }
                      >
                        {(label) => <span class="roster__preview">{label()}</span>}
                      </Show>
                    }
                  >
                    <span class="roster__state roster__state--working" data-roster-state="working">
                      {stateLabel()}
                    </span>
                  </Show>
                }
              >
                <span class="roster__preview">
                  <span class="roster__draft-prefix" data-roster-draft>
                    {t("roster.draftPrefix")}
                  </span>
                  {draft()}
                </span>
              </Show>
            }
          >
            <span
              class={`roster__state roster__state--waiting${
                props.waitingSummary?.tone === "bad" ? " roster__state--danger" : ""
              }`}
              data-roster-state="waiting"
            >
              {stateLabel()}
            </span>
          </Show>
        </span>
        <Show when={props.mobile}>
          <Show when={time() || dotKind()}>
            <span class="roster__trail" data-roster-trail>
              <Show when={time()}>{(at) => <span class="roster__time">{at()}</span>}</Show>
              <Show when={dotKind()}>
                {(kind) => (
                  <span
                    class={`roster__dot roster__dot--trail roster__dot--${kind()}`}
                    data-roster-dot={kind()}
                    aria-hidden="true"
                  />
                )}
              </Show>
            </span>
          </Show>
        </Show>
      </button>
      <TooltipPopover
        anchor={rowEl()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={collapsedTitle()}
        onClose={tip.hide}
      />
    </>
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
      <Field label={t("group.new.name")}>
        <Input
          ref={(element) => {
            input = element;
          }}
          name="group_name"
          type="text"
          value={name()}
          placeholder={t("group.new.nameHint")}
          onInput={(event) => setName(event.currentTarget.value)}
        />
      </Field>
      <Field label={t("group.new.description")}>
        <Input
          type="text"
          name="group_description"
          maxlength={280}
          value={description()}
          placeholder={t("group.new.descriptionPlaceholder")}
          onInput={(event) => setDescription(event.currentTarget.value)}
        />
      </Field>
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
