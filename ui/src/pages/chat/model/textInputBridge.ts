import { type ControlEvent, keysymFor } from "./input";
import type { ScreenCapabilities } from "./screen";

// The one browser text path a controlled Screen uses.
//
// A physical keyboard, a phone's soft keyboard, an input method, and a paste
// all reach the remote desktop through one hidden textarea. Its value is a
// sentinel zero-width space: every character the browser inserts into it is
// read once and sent as text or as a key, and the field is then reset to the
// sentinel. The sentinel is what makes an empty Backspace still produce an
// input event on a phone, where an empty field would otherwise insert nothing.
//
// Keys with a fixed X keysym (letters, named keys, modifiers, and modified
// characters) travel as key events, so a desktop's own shortcuts and key
// repeats work. Text without modifiers, an input method's composition, and a
// paste travel as text events, because no keyboard layout can name them.

// A sticky modifier the toolbar turned on. A one-shot modifier goes back up
// after the next key or text; a locked one stays down until it is turned off.
export interface ModifierState {
  keysym: number;
  locked: boolean;
}

export interface TextInputOptions {
  // Whether this viewer holds the screen right now.
  controlled: () => boolean;
  // Sends one input event to the desktop.
  send: (event: ControlEvent) => void;
  // What the Space and Computer can do with input, read at each send: an
  // older Space offers no text path, and its key path still works.
  capabilities: () => ScreenCapabilities;
  // The hidden field's accessible name.
  ariaLabel?: string;
  // The soft keyboard opened or closed.
  onKeyboardChange?: (open: boolean) => void;
  // The sticky modifiers now held down, in the order they were turned on.
  onModifiersChange?: (modifiers: ModifierState[]) => void;
  // A paste could not read the clipboard, or the Computer cannot take text.
  onError?: (code: "clipboard" | "text_unsupported") => void;
  // Ctrl+Alt+Escape asks the panel for a local way out; the key is not sent.
  onEscapeHatch?: () => void;
}

export interface TextInput {
  // Focuses the hidden field so a physical keyboard can type. `openKeyboard`
  // asks for the mobile soft keyboard explicitly (the keyboard button); a
  // silent focus reports nothing, so a mouse click or a forwarded physical
  // key does not pop the soft keyboard and its extended key row.
  focus(options?: { openKeyboard?: boolean }): void;
  // Blurs the field and releases everything the bridge pressed.
  blur(): void;
  // Enables typing only while the viewer holds a live, writable screen.
  setEnabled(enabled: boolean): void;
  // Taps one extended-strip key, applying the sticky modifiers.
  sendKey(keysym: number): void;
  // Turns a sticky modifier on or off for one key or for good.
  toggleModifier(keysym: number): void;
  lockModifier(keysym: number): void;
  // Reads the local clipboard and sends it as text.
  paste(): void;
  destroy(): void;
}

// The sentinel the hidden field always holds between inputs. It is a zero-
// width space, which is a real character to the browser: Backspace has
// something to delete, and a selection position after it is exactly one.
const ANCHOR = "\u200B";
const DEFAULT_LABEL = "Type on the remote screen";

const ENTER_KEYSYM = 0xff0d;
const BACKSPACE_KEYSYM = 0xff08;
const DELETE_KEYSYM = 0xffff;
// Safari can send an Enter keydown right after a composition ends to confirm
// it; that Enter belongs to the input method, not the desktop.
const COMPOSITION_ENTER_GUARD_MS = 50;
// Input types a composition's commit or its composing-region cleanup can
// produce. Safari reports a composition deletion through beforeinput with
// these types; it is not a desktop Backspace.
const COMPOSITION_DELETE_TYPES = new Set(["deleteByComposition", "deleteCompositionText"]);
const COMPOSITION_INPUT_TYPES = new Set([
  "insertCompositionText",
  "insertFromComposition",
  ...COMPOSITION_DELETE_TYPES,
]);

// Modifier keysyms shift, control, and alt produce, including the right-hand
// variants. A physical modifier is held by its own keydown/keyup; it does not
// consume a sticky modifier the toolbar set.
const MODIFIER_KEYSYMS = new Set([
  0xffe1, 0xffe2, 0xffe3, 0xffe4, 0xffe7, 0xffe8, 0xffe9, 0xffea, 0xffeb, 0xffec,
]);
// Meta and Super keysyms: macOS swallows the keyups of ordinary keys pressed
// while Meta is held, so lifting Meta releases them here.
const META_KEYSYMS = new Set([0xffe7, 0xffe8, 0xffeb, 0xffec]);

function nowMs(): number {
  return typeof performance !== "undefined" && typeof performance.now === "function"
    ? performance.now()
    : Date.now();
}

function keyIdOf(event: KeyboardEvent): string {
  return event.code !== "" ? event.code : `key:${event.key}`;
}

function stripAnchor(value: string): string {
  return value.replaceAll(ANCHOR, "");
}

// Windows clipboards and input methods often submit CRLF or a lone CR. The
// Space refuses a text event carrying a carriage return, so a line ending
// reaches the desktop as one newline and every other character is untouched.
function normalizeText(text: string): string {
  return text.replace(/\r\n?/g, "\n");
}

// Safari's paste and replacement beforeinput events can carry their text on
// dataTransfer while data is null. An unreadable transfer is treated as none.
function dataTransferText(event: InputEvent): string {
  try {
    return event.dataTransfer?.getData("text/plain") ?? "";
  } catch {
    return "";
  }
}

/**
 * Attaches the hidden text field that carries typing to one screen.
 *
 * The field starts disabled; the panel enables it only while the viewer holds
 * a live, writable screen. It is appended to `host`, and removing the returned
 * handle removes it and releases every key it pressed.
 */
export function attachTextInput(host: HTMLElement, options: TextInputOptions): TextInput {
  const textarea = document.createElement("textarea");
  textarea.className = "screen__ime-bridge";
  textarea.setAttribute("aria-label", options.ariaLabel ?? DEFAULT_LABEL);
  textarea.setAttribute("autocapitalize", "off");
  textarea.setAttribute("autocomplete", "off");
  textarea.setAttribute("autocorrect", "off");
  textarea.spellcheck = false;
  textarea.setAttribute("enterkeyhint", "send");
  textarea.disabled = true;
  textarea.value = ANCHOR;
  host.appendChild(textarea);

  let enabled = false;
  let destroyed = false;
  // An input method is between compositionstart and compositionend. Its
  // half-finished updates are discarded; only the committed text is sent.
  let composing = false;
  // The sentinel reset is in flight. Events the browser fires while it is
  // reset belong to this module, not to the reader.
  let resetting = false;
  // A keydown already turned an input into a Key event; the beforeinput or
  // input event that may follow the same native event must not send it twice.
  // The guard is cleared by the paired input event or by the next macrotask;
  // a microtask would clear it before the browser's default action runs.
  let keyConsumed = false;
  let keyGuardTimer: ReturnType<typeof setTimeout> | null = null;
  // The input event that follows a composition's commit repeats the text the
  // commit already sent. It is consumed once or cleared by the next macrotask.
  let ignoreInput = false;
  let ignoreGuardTimer: ReturnType<typeof setTimeout> | null = null;
  // When the last composition ended, so Safari's confirming Enter is ignored
  // for a moment afterward.
  let compositionEndedAt: number | null = null;
  let compositionEnterGuard = false;
  let compositionEnterTimer: ReturnType<typeof setTimeout> | null = null;
  // The focus() call in progress asked for the soft keyboard or only for the
  // hidden field; the focus event reads it and clears it.
  let pendingFocusKeyboard: boolean | null = null;
  let keyboardOpen = false;
  // The physical keys this bridge pressed, by the browser's own key code, with
  // the keysym its keydown sent. A keyup sends exactly that keysym.
  const keys = new Map<string, number>();
  // Sticky modifiers the toolbar turned on, in activation order.
  const sticky = new Map<number, boolean>();

  const active = () => enabled && !destroyed && options.controlled();

  function resetAnchor() {
    resetting = true;
    try {
      textarea.value = ANCHOR;
      textarea.setSelectionRange(ANCHOR.length, ANCHOR.length);
    } catch {
      // Some embedded webviews refuse a selection change on a hidden field;
      // the sentinel value alone still keeps the next input meaningful.
    } finally {
      resetting = false;
    }
  }

  function clearKeyConsumed() {
    keyConsumed = false;
    if (keyGuardTimer !== null) {
      clearTimeout(keyGuardTimer);
      keyGuardTimer = null;
    }
  }

  function holdKeyConsumed() {
    keyConsumed = true;
    if (keyGuardTimer !== null) clearTimeout(keyGuardTimer);
    keyGuardTimer = setTimeout(() => {
      keyGuardTimer = null;
      keyConsumed = false;
    }, 0);
  }

  function clearIgnoreInput() {
    ignoreInput = false;
    if (ignoreGuardTimer !== null) {
      clearTimeout(ignoreGuardTimer);
      ignoreGuardTimer = null;
    }
  }

  function clearCompositionEnterGuard() {
    compositionEndedAt = null;
    compositionEnterGuard = false;
    if (compositionEnterTimer !== null) {
      clearTimeout(compositionEnterTimer);
      compositionEnterTimer = null;
    }
  }

  function holdCompositionEnterGuard() {
    compositionEndedAt = nowMs();
    compositionEnterGuard = true;
    if (compositionEnterTimer !== null) clearTimeout(compositionEnterTimer);
    compositionEnterTimer = setTimeout(() => {
      compositionEnterTimer = null;
      compositionEnterGuard = false;
    }, COMPOSITION_ENTER_GUARD_MS);
  }

  function holdIgnoreInput() {
    ignoreInput = true;
    if (ignoreGuardTimer !== null) clearTimeout(ignoreGuardTimer);
    ignoreGuardTimer = setTimeout(() => {
      ignoreGuardTimer = null;
      ignoreInput = false;
    }, 0);
  }

  function setKeyboardOpen(open: boolean) {
    if (keyboardOpen === open) return;
    keyboardOpen = open;
    options.onKeyboardChange?.(open);
  }

  function modifierStates(): ModifierState[] {
    return [...sticky.entries()].map(([keysym, locked]) => ({ keysym, locked }));
  }

  function reportModifiers() {
    options.onModifiersChange?.(modifierStates());
  }

  function sendKeyEvent(keysym: number, pressed: boolean) {
    options.send({ kind: "key", keysym, pressed });
  }

  // Sends one text chunk. A Space that does not speak text drops it and the
  // panel hears why; the field is still reset by the caller.
  function sendText(text: string, report: boolean): boolean {
    const normalized = normalizeText(text);
    if (normalized === "") return false;
    if (!options.capabilities().text) {
      if (report) options.onError?.("text_unsupported");
      return false;
    }
    // Text must never be injected under a held modifier, or the desktop turns
    // it into a shortcut. Sticky modifiers go up first: a one-shot is cleared
    // and reported, and a locked one is put back down after the text.
    const raised = raiseStickyModifiers();
    if (raised.cleared) reportModifiers();
    options.send({ kind: "text", text: normalized });
    for (const keysym of raised.locked) sendKeyEvent(keysym, true);
    return true;
  }

  // Raises every sticky modifier before text. Locked ones stay in the sticky
  // state so the caller can put them back down after the text; one-shot ones
  // are cleared here.
  function raiseStickyModifiers(): { locked: number[]; cleared: boolean } {
    const locked: number[] = [];
    let cleared = false;
    for (const [keysym, isLocked] of [...sticky.entries()]) {
      sendKeyEvent(keysym, false);
      if (isLocked) {
        locked.push(keysym);
      } else {
        sticky.delete(keysym);
        cleared = true;
      }
    }
    return { locked, cleared };
  }

  // A one-shot sticky modifier goes back up after the key it modified. A
  // locked one stays down. Text has its own raise and re-press order above.
  function releaseOneShot() {
    let released = false;
    for (const [keysym, locked] of [...sticky.entries()]) {
      if (locked) continue;
      sticky.delete(keysym);
      sendKeyEvent(keysym, false);
      released = true;
    }
    if (released) reportModifiers();
  }

  // Taps one key: down, up, then any one-shot modifier goes back up.
  function tapKey(keysym: number) {
    sendKeyEvent(keysym, true);
    sendKeyEvent(keysym, false);
    releaseOneShot();
  }

  // Returns the fixed keysym of a single-character typed text when the toolbar
  // holds a sticky modifier, so Ctrl/Alt with a soft keyboard's character
  // becomes a real chord (Ctrl+C, Ctrl+A, Ctrl+V, Alt+Tab). A paste and a
  // multi-character input method commit keep the text path.
  function stickyComboKeysym(text: string): number | null {
    if (sticky.size === 0) return null;
    const characters = Array.from(text);
    if (characters.length !== 1) return null;
    return keysymFor(characters[0] ?? "", { unicode: false });
  }

  // Sends typed text, as a sticky-modifier chord when the text is one fixed
  // key and the source allows it, otherwise as text. `allowCombo` is false for
  // paste and replacement, where a modifier must never turn the text into a
  // shortcut.
  function sendTypedText(text: string, report: boolean, allowCombo: boolean): boolean {
    const combo = allowCombo ? stickyComboKeysym(text) : null;
    if (combo !== null) {
      tapKey(combo);
      return true;
    }
    return sendText(text, report);
  }

  // The explicit paste shortcut is a local action. The physical Ctrl/Cmd and
  // Shift keydowns were already sent to the desktop, so they go back up before
  // the clipboard text is read and injected, then back down for as long as the
  // keys stay held. Their keyups still release them afterwards.
  function releasePhysicalModifiers(): { id: string; keysym: number }[] {
    const released: { id: string; keysym: number }[] = [];
    for (const [id, keysym] of keys.entries()) {
      if (MODIFIER_KEYSYMS.has(keysym)) {
        sendKeyEvent(keysym, false);
        released.push({ id, keysym });
      }
    }
    return released;
  }

  // Releases every held non-modifier key and forgets it. A macOS Meta keyup
  // can arrive without the ordinary keys' keyups, which would otherwise leave
  // them repeating on the desktop until another keyup arrived.
  function releaseHeldKeys() {
    const held = [...keys.entries()].filter(([, keysym]) => !MODIFIER_KEYSYMS.has(keysym));
    for (const [id, keysym] of held) {
      keys.delete(id);
      sendKeyEvent(keysym, false);
    }
  }

  function restorePhysicalModifiers(released: { id: string; keysym: number }[]) {
    if (!active()) return;
    for (const { id, keysym } of released) {
      if (keys.get(id) === keysym) sendKeyEvent(keysym, true);
    }
  }

  // Releases everything this bridge is holding and forgets it. The control
  // state is read once here: a bridge that lost control clears its own state
  // without sending releases the Space would drop or another viewer could
  // inherit.
  function releaseAll() {
    const heldKeys = [...keys.values()];
    const heldModifiers = [...sticky.keys()];
    const hadModifiers = sticky.size > 0;
    keys.clear();
    sticky.clear();
    composing = false;
    clearCompositionEnterGuard();
    pendingFocusKeyboard = null;
    clearKeyConsumed();
    clearIgnoreInput();
    resetAnchor();
    const controlled = options.controlled();
    if (controlled) {
      for (const keysym of heldKeys) sendKeyEvent(keysym, false);
      for (const keysym of heldModifiers) sendKeyEvent(keysym, false);
    }
    if (hadModifiers) reportModifiers();
  }

  function onCompositionStart() {
    if (!active()) return;
    composing = true;
  }

  function onCompositionEnd(event: CompositionEvent) {
    composing = false;
    holdCompositionEnterGuard();
    if (!active()) {
      resetAnchor();
      return;
    }
    const raw = typeof event.data === "string" ? event.data : textarea.value;
    const text = stripAnchor(raw);
    resetAnchor();
    holdIgnoreInput();
    // A commit follows the same rule as insertText: one fixed key under a
    // sticky modifier is a real chord (Gboard types a single Latin letter
    // through a composition cycle), while multi-character or CJK commits lift
    // the modifier and travel as text. A Space without text input reports why
    // instead of dropping it.
    if (text !== "") sendTypedText(text, true, true);
  }

  function onKeyDown(event: KeyboardEvent) {
    if (!active()) return;
    // A soft keyboard and an input method speak through beforeinput/input or
    // composition; their keydown carries no character to send as a key.
    if (composing || event.isComposing || event.keyCode === 229 || event.key === "Unidentified") {
      return;
    }
    // Safari sends Enter after compositionend to confirm the composition; it
    // must not also become a desktop Enter.
    if (
      event.key === "Enter" &&
      compositionEnterGuard &&
      compositionEndedAt !== null &&
      nowMs() - compositionEndedAt <= COMPOSITION_ENTER_GUARD_MS
    ) {
      clearCompositionEnterGuard();
      event.preventDefault();
      resetAnchor();
      return;
    }
    clearKeyConsumed();
    clearIgnoreInput();
    // An explicit local paste and the local way out are the two shortcuts the
    // panel owns; neither is a key the desktop should see.
    if ((event.ctrlKey || event.metaKey) && event.shiftKey && event.key.toLowerCase() === "v") {
      event.preventDefault();
      pasteWith(releasePhysicalModifiers());
      return;
    }
    if (event.ctrlKey && event.altKey && event.key === "Escape") {
      event.preventDefault();
      options.onEscapeHatch?.();
      return;
    }
    // A named key and a printable ASCII character have a fixed keysym. A
    // non-ASCII character does too only when a modifier gives the desktop a
    // reason to see a key; otherwise it is text.
    let keysym = keysymFor(event.key, { unicode: false });
    if (keysym === null) {
      const unicode = keysymFor(event.key);
      // Shift alone is a character, not a shortcut: Shift+punctuation and
      // Shift+accented letters travel as text so the desktop's own layout and
      // input method see the character, not a key chord.
      const modified = event.ctrlKey || event.altKey || event.metaKey || sticky.size > 0;
      if (unicode !== null && modified) keysym = unicode;
    }
    if (keysym === null) return;
    event.preventDefault();
    // A pure modifier keydown edits nothing and has no beforeinput of its own;
    // holding the consumed guard would swallow the character that follows it.
    if (!MODIFIER_KEYSYMS.has(keysym)) holdKeyConsumed();
    const id = keyIdOf(event);
    if ((event.repeat && !keys.has(id)) || keys.has(id)) {
      // Auto-repeat belongs to the desktop, which already has the key down.
      resetAnchor();
      return;
    }
    keys.set(id, keysym);
    sendKeyEvent(keysym, true);
    if (!MODIFIER_KEYSYMS.has(keysym)) releaseOneShot();
    resetAnchor();
  }

  function onKeyUp(event: KeyboardEvent) {
    if (!active()) return;
    const id = keyIdOf(event);
    const keysym = keys.get(id);
    if (keysym === undefined) return;
    keys.delete(id);
    // The key is no longer waiting for its own beforeinput; anything the
    // browser reports after the release is a new input.
    clearKeyConsumed();
    event.preventDefault();
    sendKeyEvent(keysym, false);
    if (META_KEYSYMS.has(keysym)) releaseHeldKeys();
    resetAnchor();
  }

  function onBeforeInput(event: InputEvent) {
    if (!active()) return;
    if (composing || event.isComposing || resetting) return;
    const type = event.inputType;
    if (keyConsumed) {
      // The key's own beforeinput: the keydown already sent it, and the
      // paired input event is consumed by the same guard.
      event.preventDefault();
      resetAnchor();
      return;
    }
    if (ignoreInput) {
      if (typeof type === "string" && COMPOSITION_INPUT_TYPES.has(type)) {
        event.preventDefault();
        resetAnchor();
        return;
      }
      // A fresh input cycle; the stale commit guard must not swallow it.
      clearIgnoreInput();
    }
    // A non-cancelable beforeinput or a replacement cannot be stopped, so the
    // input event that follows the same edit is consumed instead of sending
    // the text twice.
    const completesCycle = !event.cancelable || type === "insertReplacementText";
    switch (type) {
      case "insertText":
      case "insertCompositionText":
      case "insertFromComposition":
      case "insertReplacementText":
      case "insertFromPaste":
      case "insertFromDrop": {
        const compositionCommit =
          type === "insertCompositionText" || type === "insertFromComposition";
        // Safari can report the edit only through the field's default action,
        // with no data or transfer. Leave it alone; the input event that
        // follows delivers the text instead of this event swallowing it.
        const raw = typeof event.data === "string" ? event.data : dataTransferText(event);
        if (raw === "") {
          if (compositionCommit && sticky.size === 0) resetAnchor();
          return;
        }
        // Outside an active composition a composition input is normally
        // paired with the field's own edit; without a sticky modifier that
        // edit and the input fallback keep owning it.
        if (compositionCommit && sticky.size === 0) {
          resetAnchor();
          return;
        }
        event.preventDefault();
        const text = stripAnchor(raw);
        resetAnchor();
        if (text !== "") {
          if (type === "insertText" || compositionCommit) sendTypedText(text, true, true);
          else sendText(text, true);
        }
        if (completesCycle) holdIgnoreInput();
        return;
      }
      case "insertLineBreak":
      case "insertParagraph":
        event.preventDefault();
        resetAnchor();
        tapKey(ENTER_KEYSYM);
        if (completesCycle) holdIgnoreInput();
        return;
      case "deleteContentBackward":
        event.preventDefault();
        resetAnchor();
        tapKey(BACKSPACE_KEYSYM);
        if (completesCycle) holdIgnoreInput();
        return;
      case "deleteContentForward":
        event.preventDefault();
        resetAnchor();
        tapKey(DELETE_KEYSYM);
        if (completesCycle) holdIgnoreInput();
        return;
      case "deleteByComposition":
      case "deleteCompositionText":
        // Composition cleanup is never a desktop Backspace, even when the
        // commit guard is not held.
        event.preventDefault();
        resetAnchor();
        return;
      default:
        break;
    }
    if (typeof type === "string" && type.startsWith("delete")) {
      // Other deletions name a word, a line, or a cut; keep one direction of
      // Backspace or Delete rather than letting the field delete its sentinel.
      event.preventDefault();
      resetAnchor();
      tapKey(type.includes("Forward") ? DELETE_KEYSYM : BACKSPACE_KEYSYM);
      if (completesCycle) holdIgnoreInput();
      return;
    }
    resetAnchor();
  }

  function onInput(event: Event) {
    if (!active()) return;
    if (composing || (event as InputEvent).isComposing === true || resetting) return;
    if (keyConsumed) {
      clearKeyConsumed();
      resetAnchor();
      return;
    }
    if (ignoreInput) {
      clearIgnoreInput();
      resetAnchor();
      return;
    }
    const type = (event as InputEvent).inputType;
    if (typeof type === "string" && COMPOSITION_DELETE_TYPES.has(type)) {
      // A browser that could not cancel the composition deletion must not let
      // its input fallback look like an empty Backspace.
      resetAnchor();
      return;
    }
    const raw = textarea.value;
    const text = stripAnchor(raw);
    resetAnchor();
    if (text !== "") {
      sendTypedText(text, true, true);
      return;
    }
    // A phone Backspace on an otherwise empty field deletes the zero-width
    // sentinel and fires an input event without a beforeinput. The sentinel
    // disappearing is that Backspace, not an empty edit.
    if (!raw.includes(ANCHOR)) tapKey(BACKSPACE_KEYSYM);
  }

  function onPaste(event: ClipboardEvent) {
    if (!active()) return;
    event.preventDefault();
    let text = "";
    try {
      text = event.clipboardData?.getData("text/plain") ?? "";
    } catch {
      text = "";
    }
    resetAnchor();
    if (text !== "") sendText(text, true);
  }

  function onFocus() {
    if (!enabled || destroyed) return;
    resetAnchor();
    const requested = pendingFocusKeyboard;
    pendingFocusKeyboard = null;
    if (requested === false) return;
    setKeyboardOpen(true);
  }

  function onBlur() {
    if (destroyed) return;
    pendingFocusKeyboard = null;
    releaseAll();
    setKeyboardOpen(false);
  }

  function onVisibilityChange() {
    if (document.visibilityState === "hidden") releaseAll();
  }

  function focus(options: { openKeyboard?: boolean } = {}) {
    if (!enabled || destroyed) return;
    resetAnchor();
    const openKeyboard = options.openKeyboard === true;
    pendingFocusKeyboard = openKeyboard;
    try {
      textarea.focus({ preventScroll: true });
    } finally {
      pendingFocusKeyboard = null;
    }
    // Report the soft keyboard only when the field actually holds focus; a
    // refused focus must not leave the keyboard state stuck open.
    if (document.activeElement !== textarea) {
      setKeyboardOpen(false);
      return;
    }
    if (openKeyboard) setKeyboardOpen(true);
  }

  function blur() {
    if (destroyed) return;
    textarea.blur();
    releaseAll();
    setKeyboardOpen(false);
  }

  function setEnabled(next: boolean) {
    if (destroyed || enabled === next) return;
    enabled = next;
    textarea.disabled = !next;
    if (next) {
      resetAnchor();
      return;
    }
    textarea.blur();
    releaseAll();
    setKeyboardOpen(false);
  }

  function sendKey(keysym: number) {
    if (!active()) return;
    tapKey(keysym);
  }

  function toggleModifier(keysym: number) {
    if (!active()) return;
    if (sticky.has(keysym)) {
      sticky.delete(keysym);
      sendKeyEvent(keysym, false);
      reportModifiers();
      return;
    }
    sticky.set(keysym, false);
    sendKeyEvent(keysym, true);
    reportModifiers();
  }

  function lockModifier(keysym: number) {
    if (!active()) return;
    if (sticky.has(keysym)) {
      if (sticky.get(keysym) === true) return;
      sticky.set(keysym, true);
      reportModifiers();
      return;
    }
    sticky.set(keysym, true);
    sendKeyEvent(keysym, true);
    reportModifiers();
  }

  function pasteWith(released: { id: string; keysym: number }[] = []) {
    if (!active()) return;
    const clipboard = typeof navigator === "undefined" ? undefined : navigator.clipboard;
    if (typeof clipboard?.readText !== "function") {
      options.onError?.("clipboard");
      restorePhysicalModifiers(released);
      return;
    }
    let reading: Promise<string>;
    try {
      reading = clipboard.readText();
    } catch {
      options.onError?.("clipboard");
      restorePhysicalModifiers(released);
      return;
    }
    void reading.then(
      (text) => {
        if (destroyed || !active()) return;
        if (typeof text === "string" && text !== "") sendText(text, true);
        restorePhysicalModifiers(released);
      },
      () => {
        if (destroyed) return;
        options.onError?.("clipboard");
        restorePhysicalModifiers(released);
      },
    );
  }

  function paste() {
    pasteWith();
  }

  function destroy() {
    if (destroyed) return;
    destroyed = true;
    releaseAll();
    setKeyboardOpen(false);
    textarea.removeEventListener("compositionstart", onCompositionStart);
    textarea.removeEventListener("compositionend", onCompositionEnd);
    textarea.removeEventListener("keydown", onKeyDown);
    textarea.removeEventListener("keyup", onKeyUp);
    textarea.removeEventListener("beforeinput", onBeforeInput);
    textarea.removeEventListener("input", onInput);
    textarea.removeEventListener("paste", onPaste);
    textarea.removeEventListener("focus", onFocus);
    textarea.removeEventListener("blur", onBlur);
    document.removeEventListener("visibilitychange", onVisibilityChange);
    textarea.remove();
  }

  textarea.addEventListener("compositionstart", onCompositionStart);
  textarea.addEventListener("compositionend", onCompositionEnd);
  textarea.addEventListener("keydown", onKeyDown);
  textarea.addEventListener("keyup", onKeyUp);
  textarea.addEventListener("beforeinput", onBeforeInput);
  textarea.addEventListener("input", onInput);
  textarea.addEventListener("paste", onPaste);
  textarea.addEventListener("focus", onFocus);
  textarea.addEventListener("blur", onBlur);
  document.addEventListener("visibilitychange", onVisibilityChange);
  resetAnchor();

  return {
    focus,
    blur,
    setEnabled,
    sendKey,
    toggleModifier,
    lockModifier,
    paste,
    destroy,
  };
}
