import { isModalOpen, isTopShortcutLayer, shortcutLayerCount } from "@/shared/lib/interaction";

// One document-level dispatcher for QuestionCard shortcuts. Every mounted card
// registers one instance; the dispatcher picks the single foreground receiver
// from the instances that are actually interactive in the top layer. A card
// behind an overlay, inert root, hidden ancestor, suspended host, or another
// card in the same layer never receives the global fallback.

export interface QuestionShortcutRegistration {
  token: symbol;
  element: () => HTMLElement | undefined;
  active: () => boolean;
  handle: (event: KeyboardEvent, inside: boolean) => void;
}

const registrations = new Map<symbol, QuestionShortcutRegistration>();
let listening = false;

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
// covering layer opens or closes.
export function isQuestionForeground(element: HTMLElement): boolean {
  if (typeof document === "undefined" || !element.isConnected) return false;
  if (element.closest("[inert]") !== null) return false;
  for (let node: HTMLElement | null = element; node !== null; node = node.parentElement) {
    if (node.hidden || node.getAttribute("aria-hidden") === "true") return false;
    if (node.inert === true) return false;
  }
  const triage = element.closest(".triage-panel");
  if (triage !== null) {
    return !isModalOpen() && shortcutLayerCount() > 0 && isTopShortcutLayer("triage");
  }
  const dialog = element.closest(".dialog-layer");
  if (dialog !== null) {
    if (!isModalOpen()) return false;
    const dialogs = document.querySelectorAll(".dialog-layer");
    const top = dialogs.length > 0 ? dialogs[dialogs.length - 1] : null;
    return top === dialog;
  }
  return !isModalOpen() && shortcutLayerCount() === 0;
}

function onDocumentKeyDown(event: KeyboardEvent): void {
  if (event.defaultPrevented) return;
  const target = event.target;
  const candidates: QuestionShortcutRegistration[] = [];
  for (const registration of registrations.values()) {
    if (!registration.active()) continue;
    const element = registration.element();
    if (element === undefined || !isQuestionForeground(element)) continue;
    candidates.push(registration);
  }
  if (candidates.length === 0) return;
  const inside = candidates.filter((registration) => {
    const element = registration.element();
    return element !== undefined && target instanceof Node && element.contains(target);
  });
  if (inside.length > 0) {
    inside[0]?.handle(event, true);
    return;
  }
  if (isTypingTarget(target)) return;
  if (candidates.length !== 1) return;
  candidates[0]?.handle(event, false);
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
