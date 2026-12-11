import { createEffect, createSignal, createUniqueId } from "solid-js";
import type { Message, MessageRoute } from "@/shared/api";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import type { ChatIdentity } from "./identity";
import type { ChatViewProps } from "./props";

type ComposerProps = Pick<
  ChatViewProps,
  "group" | "bot" | "submitting" | "draft" | "edits" | "retiring" | "onDraft" | "onEdit" | "onSend"
>;

// One mounted Chat's composer state. The page owns the draft and its edit
// count; this owns the visit-local File, Group mentions, and reply target.
export function createComposer(
  props: ComposerProps,
  identity: ChatIdentity,
  onJoinFoot: () => void,
  sendMessage: ComposerProps["onSend"] = props.onSend,
  blocked: () => boolean = () => false,
) {
  const [attachment, setAttachment] = createSignal<File | null>(null);
  const [dragging, setDragging] = createSignal(false);
  const [mentionOpen, setMentionOpen] = createSignal(false);
  const [mentionQuery, setMentionQuery] = createSignal("");
  const [mentions, setMentions] = createSignal<string[]>([]);
  const [allBots, setAllBots] = createSignal(false);
  const [reply, setReply] = createSignal<Message | null>(null);
  let form: HTMLFormElement | undefined;
  let composer: HTMLTextAreaElement | undefined;
  let picker: HTMLInputElement | undefined;
  const setForm = (element: HTMLFormElement | undefined) => {
    form = element;
  };
  const setComposer = (element: HTMLTextAreaElement | undefined) => {
    composer = element;
  };
  const setPicker = (element: HTMLInputElement | undefined) => {
    picker = element;
  };

  // The visit this composer belongs to: one mount, one visit of the Chat. The
  // page keeps a view mounted — hidden — while its apps answer the host's
  // teardown request, so a Chat the reader leaves and returns to reuses this
  // very composer, and each leave starts a new visit.
  const [visit, setVisit] = createSignal(0);

  // The reader left this Chat, and its view stays mounted — hidden — while its
  // apps answer the host's teardown request. A File the composer picked belongs
  // to the visit that just ended, so it goes now rather than when the frame
  // unmounts: a quick return reuses this very composer. The draft is the page's
  // own, and it stays for the Chat.
  createEffect(
    () => props.retiring,
    (leaving) => {
      if (!leaving) return;
      setVisit((count) => count + 1);
      setAttachment(null);
      setDragging(false);
      setMentionOpen(false);
      setReply(null);
    },
  );

  // Close the Group mention listbox on outside press, Escape, or iframe focus.
  createEffect(
    () => mentionOpen(),
    (open) => {
      if (!open) return;
      const onPointerDown = (event: PointerEvent) => {
        if (form !== undefined && !form.contains(event.target as Node)) {
          setMentionOpen(false);
        }
      };
      const onIframeBlur = () => {
        if (document.activeElement?.tagName === "IFRAME") setMentionOpen(false);
      };
      const releaseLayer = openShortcutLayer({
        id: "composer-mention",
        close: () => setMentionOpen(false),
      });
      document.addEventListener("pointerdown", onPointerDown, true);
      window.addEventListener("blur", onIframeBlur);
      return () => {
        releaseLayer();
        document.removeEventListener("pointerdown", onPointerDown, true);
        window.removeEventListener("blur", onIframeBlur);
      };
    },
  );

  const mentionMatches = () => {
    const query = mentionQuery().trim().toLocaleLowerCase();
    return identity
      .groupMembers()
      .filter((member) => member.name.toLocaleLowerCase().includes(query))
      .sort((left, right) => left.name.localeCompare(right.name));
  };

  function edit(value: string) {
    props.onEdit(value);
    if (!props.group) return;
    setMentions((current) =>
      current.filter((id) => {
        const member = identity.groupMembers().find((known) => known.id === id);
        return member === undefined || value.includes(`@${member.name}`);
      }),
    );
    if (allBots() && !value.includes("@all")) setAllBots(false);
    const caret = composer?.selectionStart ?? value.length;
    const before = value.slice(0, caret);
    const match = /(?:^|\s)@([^\s@]*)$/.exec(before);
    if (match) {
      setMentionQuery(match[1] ?? "");
      setMentionActive(0);
      setMentionOpen(true);
    } else {
      setMentionOpen(false);
      setMentionQuery("");
    }
  }

  function insertMention(name: string) {
    const token = `@${name} `;
    const caret = composer?.selectionStart ?? props.draft.length;
    const before = props.draft.slice(0, caret);
    const match = /(?:^|\s)@([^\s@]*)$/.exec(before);
    const start = match ? caret - (match[1]?.length ?? 0) - 1 : caret;
    const separator = !match && start > 0 && !/\s$/.test(props.draft.slice(0, start)) ? " " : "";
    const next = `${props.draft.slice(0, start)}${separator}${token}${props.draft.slice(caret)}`;
    props.onEdit(next);
    setMentionOpen(false);
    setMentionQuery("");
    queueMicrotask(() => {
      composer?.focus();
      composer?.setSelectionRange(next.length, next.length);
    });
  }

  function chooseMention(member: { kind: "user" | "bot"; id: string; name: string }) {
    setMentions((current) => (current.includes(member.id) ? current : [...current, member.id]));
    insertMention(member.name);
  }

  function chooseAllBots() {
    setAllBots(true);
    insertMention("all");
  }

  function chooseActiveMention() {
    const members = mentionMatches();
    if (mentionActive() < members.length) {
      const member = members[mentionActive()];
      if (member) chooseMention(member);
    } else {
      chooseAllBots();
    }
  }

  function replyTo(message: Message) {
    setReply(message);
    queueMicrotask(() => composer?.focus());
  }

  function focus() {
    composer?.focus();
  }

  function attach() {
    picker?.click();
  }

  const canSend = () =>
    !blocked() &&
    !props.submitting &&
    (!!props.bot || !!props.group) &&
    (props.draft.trim() !== "" || attachment() !== null);

  async function send(event?: SubmitEvent) {
    event?.preventDefault();
    const text = props.draft;
    const file = attachment();
    // The visit and the edit count this send belongs to. A File belongs to the
    // visit that picked it, and text the User has written since moved the draft
    // on, so neither is put back over what the composer holds now.
    const started = visit();
    const edits = props.edits;
    if (!canSend()) return;
    // The reader joins the conversation at the foot again.
    onJoinFoot();
    props.onDraft("");
    setAttachment(null);
    const replyTarget = reply();
    const route: MessageRoute | undefined = props.group
      ? {
          mentions: mentions(),
          allBots: allBots(),
          replyTo: replyTarget?.id ?? null,
          ...(replyTarget ? { thread: replyTarget.thread_id ?? replyTarget.id } : {}),
        }
      : undefined;
    // The recorded Sending preference decides how a Message behaves while the
    // Run works; the composer names no per-Message mode.
    const outcome = await sendMessage(text.trim(), file, route);
    // Nothing left the composer, so it takes its text back: the text it was
    // given, and only while the User has written nothing since.
    if (outcome === "failed" && props.edits === edits) {
      props.onDraft(text);
      if (visit() === started) setAttachment(file);
    } else if (outcome !== "failed") {
      setMentions([]);
      setAllBots(false);
      setReply(null);
      setMentionOpen(false);
    }
    if (composer) composer.focus();
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.isComposing || event.keyCode === 229) return;
    if (mentionOpen() && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      event.preventDefault();
      const total = mentionMatches().length + 1;
      setMentionActive((current) =>
        event.key === "ArrowDown" ? (current + 1) % total : (current - 1 + total) % total,
      );
      return;
    }
    if (mentionOpen() && event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      chooseActiveMention();
      return;
    }
    if (event.key === "Escape" && !event.defaultPrevented && mentionOpen()) {
      event.preventDefault();
      setMentionOpen(false);
      return;
    }
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void send();
    }
  }

  function pick(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    setAttachment(input.files?.[0] ?? null);
    // Clearing lets the same file be picked again after it is removed.
    input.value = "";
  }

  function onPaste(event: ClipboardEvent) {
    if (blocked() || (!props.bot && !props.group) || props.submitting) return;
    const files = event.clipboardData?.files;
    const pasted = files && files.length > 0 ? files[0] : null;
    if (!pasted) return;
    event.preventDefault();
    setAttachment(pasted);
  }

  function onDragOver(event: DragEvent) {
    if (blocked() || (!props.bot && !props.group) || props.submitting) return;
    if (!event.dataTransfer?.types.includes("Files")) return;
    event.preventDefault();
    setDragging(true);
  }

  function onDragLeave(event: DragEvent) {
    if (
      form !== undefined &&
      event.relatedTarget instanceof Node &&
      form.contains(event.relatedTarget)
    ) {
      return;
    }
    setDragging(false);
  }

  function onDrop(event: DragEvent) {
    setDragging(false);
    if (blocked() || (!props.bot && !props.group) || props.submitting) return;
    const dropped = event.dataTransfer?.files?.[0];
    if (!dropped) return;
    event.preventDefault();
    setAttachment(dropped);
  }

  // The field's hint is visually hidden, so the field names it: a stable id per
  // mounted ChatView keeps the two tied together across a read.
  const hintId = createUniqueId();
  const mentionId = createUniqueId();
  const [mentionActive, setMentionActive] = createSignal(0);
  const activeMentionOptionId = () => {
    if (!mentionOpen()) return undefined;
    const index = mentionActive();
    return index < mentionMatches().length ? `${mentionId}-${index}` : `${mentionId}-all`;
  };

  return {
    attachment,
    setAttachment,
    dragging,
    mentionOpen,
    setMentionOpen,
    mentionQuery,
    setMentionQuery,
    mentions,
    allBots,
    reply,
    setReply,
    setForm,
    setComposer,
    setPicker,
    mentionMatches,
    edit,
    chooseMention,
    chooseAllBots,
    focus,
    attach,
    replyTo,
    canSend,
    send,
    onKeyDown,
    pick,
    onPaste,
    onDragOver,
    onDragLeave,
    onDrop,
    hintId,
    mentionId,
    mentionActive,
    setMentionActive,
    activeMentionOptionId,
  };
}

export type ComposerController = ReturnType<typeof createComposer>;
