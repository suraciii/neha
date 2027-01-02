import { createSignal } from "solid-js";
import {
  coveringShortcutLayerCount,
  isModalOpen,
  isTopCoveringShortcutLayer,
  shortcutLayerOwningTarget,
  topCoveringShortcutLayer,
} from "@/shared/lib/interaction";

// One document-level dispatcher for QuestionCard shortcuts. Every mounted card
// registers one instance; the dispatcher picks the single foreground receiver
// from the instances that are actually interactive in the top layer. A card
// behind an overlay, inert root, hidden ancestor, suspended host, or another
// card in the same layer never receives the global fallback.
//
// Three interaction scopes are kept apart:
// - direct: the key came from inside the card (focus is in the card, or a
//   shortcut is delivered to the card that contains the target);
// - same-layer: one unique foreground card in the same layer receives an
//   outer key (for example the ARTICLE or the Chat body);
// - handoff: the triage deck was suspended into the main conversation, so the
//   main Chat is visible again but the reader has not re-entered its card.
//   Handoff revokes the outer fallback until the reader explicitly engages
//   the card (click, focus, or typing in it), so a stale draft cannot be
//   submitted from the return bar or the page body.

export interface QuestionShortcutContext {
  inside: boolean;
  token: symbol;
  question: string;
  scope: "direct" | "same-layer" | "handoff";
}

export interface QuestionShortcutRegistration {
  token: symbol;
  // The Question this instance currently renders. Re-checked when a key is
  // delivered so a reused instance whose Question changed never answers an
  // old question from an old token.
  question: () => string;
  element: () => HTMLElement | undefined;
  active: () => boolean;
  // Whether the reader has explicitly re-entered this card since the latest
  // handoff began (click, focus, or typing inside it).
  engaged?: () => boolean;
  handle: (event: KeyboardEvent, context: QuestionShortcutContext) => void;
}

const registrations = new Map<symbol, QuestionShortcutRegistration>();
let listening = false;

const [handoffActive, setHandoffActive] = createSignal(false, { ownedWrite: true });
// Every handoff is a new generation: an engagement made before it (or in an
// earlier handoff) cannot authorize a key after the next one begins.
let handoffGeneration = 0;

/** Whether a suspended triage deck has handed the stage back to the Chat. */
export function questionShortcutHandoffActive(): boolean {
  return handoffActive();
}

/** The current handoff generation, compared against explicit engagements. */
export function questionShortcutHandoffGeneration(): number {
  return handoffGeneration;
}

/** Called when the triage deck suspends or resumes. */
export function setQuestionShortcutHandoff(active: boolean): void {
  if (active) handoffGeneration += 1;
  setHandoffActive(active);
}

function isTypingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  if (target instanceof HTMLElement && target.isContentEditable) return true;
  return (
    target.closest("input, textarea, select, [contenteditable]:not([contenteditable='false'])") !==
    null
  );
}

// Whether the element sits in the topmost interactive surface. The check reads
// the shared modal/shortcut signals so a card registration re-evaluates when a
// covering layer opens or closes. A non-covering layer (a docked Page pane)
// does not veto a card beside it; a covering modal or full-screen layer does.
export function isQuestionForeground(element: HTMLElement): boolean {
  if (typeof document === "undefined" || !element.isConnected) return false;
  if (element.closest("[inert]") !== null) return false;
  for (let node: HTMLElement | null = element; node !== null; node = node.parentElement) {
    if (node.hidden || node.getAttribute("aria-hidden") === "true") return false;
    if (node.inert === true) return false;
  }
  const triage = element.closest(".triage-panel");
  if (triage !== null) {
    return !isModalOpen() && isTopCoveringShortcutLayer("triage");
  }
  const dialog = element.closest(".dialog-layer");
  if (dialog !== null) {
    if (!isModalOpen()) return false;
    const top = topCoveringShortcutLayer();
    if (top !== null) {
      const owner = top.owner?.() ?? null;
      if (owner !== null) return owner === dialog || owner.contains(dialog);
      // A covering layer without an owner covers any dialog behind it.
      return false;
    }
    // A modal without a shortcut layer (escapeLayer={false}) has no owner to
    // compare; the last dialog in DOM order is the top one.
    const dialogs = document.querySelectorAll(".dialog-layer");
    const last = dialogs.length > 0 ? dialogs[dialogs.length - 1] : null;
    return last === dialog;
  }
  return !isModalOpen() && coveringShortcutLayerCount() === 0;
}

function onDocumentKeyDown(event: KeyboardEvent): void {
  if (event.defaultPrevented) return;
  const target = event.target;
  const handoff = handoffActive();
  const candidates: Array<{ registration: QuestionShortcutRegistration; inside: boolean }> = [];
  for (const registration of registrations.values()) {
    if (!registration.active()) continue;
    const element = registration.element();
    if (element === undefined || !isQuestionForeground(element)) continue;
    const inside = target instanceof Node && element.contains(target);
    // A handoff revokes every key — including one whose target is the card root
    // a route focused — for every card the reader has not explicitly re-entered
    // in this handoff generation. Only a completed click, keyboard entry into a
    // real control, or typing counts as that engagement.
    if (handoff && registration.engaged?.() !== true) continue;
    candidates.push({ registration, inside });
  }
  if (candidates.length === 0) return;
  const inside = candidates.filter((candidate) => candidate.inside);
  if (inside.length > 0) {
    const chosen = inside[0];
    if (chosen === undefined) return;
    chosen.registration.handle(event, {
      inside: true,
      token: chosen.registration.token,
      question: chosen.registration.question(),
      scope: "direct",
    });
    return;
  }
  if (isTypingTarget(target)) return;
  if (candidates.length !== 1) return;
  const chosen = candidates[0];
  if (chosen === undefined) return;
  // A key that started in another surface's owner (for example a docked Page's
  // own button) belongs to that surface, not to the Chat card beside it. Only
  // a key from the same surface domain reaches the single-card fallback.
  const chosenElement = chosen.registration.element() ?? null;
  if (shortcutLayerOwningTarget(target) !== shortcutLayerOwningTarget(chosenElement)) return;
  chosen.registration.handle(event, {
    inside: false,
    token: chosen.registration.token,
    question: chosen.registration.question(),
    scope: handoff ? "handoff" : "same-layer",
  });
}

export function registerQuestionShortcut(registration: QuestionShortcutRegistration): () => void {
  registrations.set(registration.token, registration);
  if (!listening && typeof document !== "undefined") {
    document.addEventListener("keydown", onDocumentKeyDown);
    listening = true;
  }
  return () => {
    registrations.delete(registration.token);
    if (registrations.size === 0 && listening && typeof document !== "undefined") {
      document.removeEventListener("keydown", onDocumentKeyDown);
      listening = false;
    }
  };
}
