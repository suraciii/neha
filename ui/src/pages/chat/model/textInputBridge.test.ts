import { afterEach, describe, expect, it, vi } from "vitest";

import type { ControlEvent } from "./input";
import type { ScreenCapabilities } from "./screen";
import {
  attachTextInput,
  type ModifierState,
  type TextInput,
  type TextInputOptions,
} from "./textInputBridge";

const ANCHOR = "\u200B";
const CAPABILITIES: ScreenCapabilities = {
  text: true,
  wheel_x: true,
  vault_fill: false,
  os: "linux",
};

const cleanups: (() => void)[] = [];

afterEach(() => {
  for (const cleanup of cleanups.splice(0)) cleanup();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

interface Harness {
  host: HTMLElement;
  text: TextInput;
  textarea: HTMLTextAreaElement;
  sent: ControlEvent[];
  keyboard: boolean[];
  modifiers: ModifierState[][];
  errors: string[];
  escapeHatch: ReturnType<typeof vi.fn>;
  setControlled: (controlled: boolean) => void;
  setCapabilities: (capabilities: ScreenCapabilities) => void;
}

// One bridge on a host in the document, with every callback recorded.
function setup(overrides: Partial<TextInputOptions> = {}): Harness {
  const host = document.createElement("div");
  document.body.appendChild(host);
  const sent: ControlEvent[] = [];
  const keyboard: boolean[] = [];
  const modifiers: ModifierState[][] = [];
  const errors: string[] = [];
  const escapeHatch = vi.fn();
  let controlled = true;
  let capabilities = { ...CAPABILITIES };
  const text = attachTextInput(host, {
    controlled: () => controlled,
    send: (event) => sent.push(event),
    capabilities: () => capabilities,
    onKeyboardChange: (open) => keyboard.push(open),
    onModifiersChange: (next) => modifiers.push(next),
    onError: (code) => errors.push(code),
    onEscapeHatch: escapeHatch,
    ...overrides,
  });
  cleanups.push(() => {
    text.destroy();
    host.remove();
  });
  const textarea = host.querySelector("textarea");
  if (!textarea) throw new Error("the text bridge did not create its field");
  return {
    host,
    text,
    textarea,
    sent,
    keyboard,
    modifiers,
    errors,
    escapeHatch,
    setControlled: (next) => {
      controlled = next;
    },
    setCapabilities: (next) => {
      capabilities = { ...next };
    },
  };
}

// A bridge the panel has enabled, which is the normal controlled state.
function ready(overrides: Partial<TextInputOptions> = {}) {
  const view = setup(overrides);
  view.text.setEnabled(true);
  return view;
}

function pressKey(
  target: EventTarget,
  type: "keydown" | "keyup",
  key: string,
  code: string,
  init: KeyboardEventInit & { keyCode?: number; composing?: boolean } = {},
) {
  const { keyCode, composing, ...rest } = init;
  const event = new KeyboardEvent(type, {
    key,
    code,
    bubbles: true,
    cancelable: true,
    ...rest,
  });
  if (keyCode !== undefined) Object.defineProperty(event, "keyCode", { value: keyCode });
  if (composing !== undefined) Object.defineProperty(event, "isComposing", { value: composing });
  target.dispatchEvent(event);
  return event;
}

function composition(target: EventTarget, type: string, data?: string) {
  const event = new Event(type, { bubbles: true, cancelable: true });
  if (data !== undefined) Object.defineProperty(event, "data", { value: data });
  target.dispatchEvent(event);
  return event;
}

function beforeInput(
  target: EventTarget,
  inputType: string,
  data: string | null = null,
  dataTransfer?: { getData: (type: string) => string },
) {
  const event = new Event("beforeinput", { bubbles: true, cancelable: true });
  Object.defineProperty(event, "inputType", { value: inputType });
  Object.defineProperty(event, "data", { value: data });
  Object.defineProperty(event, "isComposing", { value: false });
  if (dataTransfer !== undefined) {
    Object.defineProperty(event, "dataTransfer", { value: dataTransfer });
  }
  target.dispatchEvent(event);
  return event;
}

function inputEvent(target: EventTarget, inputType?: string) {
  const event = new Event("input", { bubbles: true, cancelable: true });
  Object.defineProperty(event, "isComposing", { value: false });
  if (inputType !== undefined) {
    Object.defineProperty(event, "inputType", { value: inputType });
  }
  target.dispatchEvent(event);
  return event;
}

function pasteEvent(target: EventTarget, text: string) {
  const event = new Event("paste", { bubbles: true, cancelable: true });
  Object.defineProperty(event, "clipboardData", {
    value: { getData: (type: string) => (type === "text/plain" ? text : "") },
  });
  target.dispatchEvent(event);
  return event;
}

function hidePage() {
  Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
  try {
    document.dispatchEvent(new Event("visibilitychange"));
  } finally {
    Reflect.deleteProperty(document, "visibilityState");
  }
}

describe("typing into a controlled screen", () => {
  it("mounts a disabled hidden field and reports keyboard focus", () => {
    const { text, textarea, keyboard } = setup();
    expect(textarea.className).toBe("screen__ime-bridge");
    expect(textarea.getAttribute("aria-label")).toBe("Type on the remote screen");
    expect(textarea.getAttribute("autocapitalize")).toBe("off");
    expect(textarea.getAttribute("autocomplete")).toBe("off");
    expect(textarea.getAttribute("autocorrect")).toBe("off");
    expect(textarea.spellcheck).toBe(false);
    expect(textarea.getAttribute("enterkeyhint")).toBe("send");
    expect(textarea.disabled).toBe(true);
    expect(textarea.value).toBe(ANCHOR);
    expect(textarea.selectionStart).toBe(1);
    expect(textarea.selectionEnd).toBe(1);

    text.focus();
    expect(document.activeElement).not.toBe(textarea);
    expect(keyboard).toEqual([]);

    text.setEnabled(true);
    expect(textarea.disabled).toBe(false);
    // A desktop auto-focus focuses the field without reporting a soft
    // keyboard, so no extended key row appears for a mouse click.
    text.focus();
    expect(document.activeElement).toBe(textarea);
    expect(keyboard).toEqual([]);
    // The phone's keyboard button asks for the soft keyboard explicitly.
    text.focus({ openKeyboard: true });
    expect(keyboard).toEqual([true]);
    // A silent focus while the keyboard is open leaves it open.
    text.focus();
    expect(keyboard).toEqual([true]);
    text.blur();
    expect(document.activeElement).not.toBe(textarea);
    expect(keyboard).toEqual([true, false]);
    // A silent focus after blur does not bring the soft keyboard back.
    text.focus();
    expect(document.activeElement).toBe(textarea);
    expect(keyboard).toEqual([true, false]);
    text.focus({ openKeyboard: true });
    expect(keyboard).toEqual([true, false, true]);
    text.blur();
    expect(keyboard).toEqual([true, false, true, false]);
    // A focus the browser itself gives the field is an open keyboard.
    textarea.focus();
    expect(keyboard).toEqual([true, false, true, false, true]);
    text.blur();

    const custom = setup({ ariaLabel: "Type for the remote desktop" });
    expect(custom.textarea.getAttribute("aria-label")).toBe("Type for the remote desktop");
  });

  it("reports a soft keyboard only when the field actually took focus", () => {
    const { text, textarea, keyboard } = ready();
    const focus = vi.spyOn(textarea, "focus").mockImplementation(() => {});
    // A refused focus leaves the field unfocused and the keyboard closed.
    text.focus({ openKeyboard: true });
    expect(document.activeElement).not.toBe(textarea);
    expect(keyboard).toEqual([]);

    // A later focus that does land reports the keyboard once.
    focus.mockRestore();
    text.focus({ openKeyboard: true });
    expect(document.activeElement).toBe(textarea);
    expect(keyboard).toEqual([true]);
    text.blur();
    expect(keyboard).toEqual([true, false]);
  });

  it("sends printable characters and named keys as key events", () => {
    const { textarea, sent } = ready();
    for (const [key, code, keysym] of [
      ["a", "KeyA", 0x61],
      ["A", "KeyA", 0x41],
      ["1", "Digit1", 0x31],
      ["!", "Digit1", 0x21],
      [" ", "Space", 0x20],
    ] as const) {
      sent.length = 0;
      const down = pressKey(textarea, "keydown", key, code);
      expect(down.defaultPrevented).toBe(true);
      expect(sent).toEqual([{ kind: "key", keysym, pressed: true }]);
      const up = pressKey(textarea, "keyup", key, code);
      expect(up.defaultPrevented).toBe(true);
      expect(sent).toEqual([
        { kind: "key", keysym, pressed: true },
        { kind: "key", keysym, pressed: false },
      ]);
    }
    for (const [key, code, keysym] of [
      ["ArrowUp", "ArrowUp", 0xff52],
      ["ArrowDown", "ArrowDown", 0xff54],
      ["ArrowLeft", "ArrowLeft", 0xff51],
      ["ArrowRight", "ArrowRight", 0xff53],
      ["Enter", "Enter", 0xff0d],
      ["Tab", "Tab", 0xff09],
      ["Escape", "Escape", 0xff1b],
      ["Backspace", "Backspace", 0xff08],
      ["Delete", "Delete", 0xffff],
      ["Home", "Home", 0xff50],
      ["End", "End", 0xff57],
      ["PageUp", "PageUp", 0xff55],
      ["PageDown", "PageDown", 0xff56],
      ["F5", "F5", 0xffc2],
      ["F12", "F12", 0xffc9],
      ["Insert", "Insert", 0xff63],
      ["CapsLock", "CapsLock", 0xffe5],
      ["PrintScreen", "PrintScreen", 0xff61],
      ["Pause", "Pause", 0xff13],
    ] as const) {
      sent.length = 0;
      pressKey(textarea, "keydown", key, code);
      expect(sent).toEqual([{ kind: "key", keysym, pressed: true }]);
      pressKey(textarea, "keyup", key, code);
      expect(sent).toEqual([
        { kind: "key", keysym, pressed: true },
        { kind: "key", keysym, pressed: false },
      ]);
    }
    sent.length = 0;
    pressKey(textarea, "keyup", "z", "KeyZ");
    expect(sent).toEqual([]);
  });

  it("maps physical modifiers, ignores repeats, and releases with the press keysym", () => {
    const { textarea, sent } = ready();
    for (const [key, code] of [
      ["Shift", "ShiftLeft"],
      ["Control", "ControlLeft"],
      ["Alt", "AltLeft"],
      ["Meta", "MetaLeft"],
    ] as const) {
      pressKey(textarea, "keydown", key, code);
    }
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe1, pressed: true },
      { kind: "key", keysym: 0xffe3, pressed: true },
      { kind: "key", keysym: 0xffe9, pressed: true },
      { kind: "key", keysym: 0xffeb, pressed: true },
    ]);
    // A held key is pressed once: auto-repeat belongs to the desktop.
    sent.length = 0;
    pressKey(textarea, "keydown", "Shift", "ShiftLeft");
    expect(sent).toEqual([]);
    pressKey(textarea, "keyup", "Shift", "ShiftLeft");
    expect(sent).toEqual([{ kind: "key", keysym: 0xffe1, pressed: false }]);

    // Shift down, A down (the letter is "A"), Shift up (the letter is now
    // "a"), A up. The release names the keysym the press named.
    sent.length = 0;
    pressKey(textarea, "keydown", "Shift", "ShiftLeft");
    pressKey(textarea, "keydown", "A", "KeyA");
    pressKey(textarea, "keyup", "Shift", "ShiftLeft");
    pressKey(textarea, "keyup", "a", "KeyA");
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe1, pressed: true },
      { kind: "key", keysym: 0x41, pressed: true },
      { kind: "key", keysym: 0xffe1, pressed: false },
      { kind: "key", keysym: 0x41, pressed: false },
    ]);
  });

  it("leaves unmodified non-ASCII to text and sends modified characters as their keysyms", () => {
    const { textarea, sent } = ready();
    const plain = pressKey(textarea, "keydown", "é", "KeyE");
    expect(plain.defaultPrevented).toBe(false);
    expect(sent).toEqual([]);
    const inserted = beforeInput(textarea, "insertText", "é");
    expect(inserted.defaultPrevented).toBe(true);
    expect(sent).toEqual([{ kind: "text", text: "é" }]);
    expect(textarea.value).toBe(ANCHOR);
    pressKey(textarea, "keyup", "é", "KeyE");
    expect(sent).toHaveLength(1);

    // A soft keyboard's keydown names no character; beforeinput carries it.
    const unidentified = pressKey(textarea, "keydown", "Unidentified", "", { keyCode: 229 });
    expect(unidentified.defaultPrevented).toBe(false);
    const legacy = pressKey(textarea, "keydown", "a", "KeyA", { keyCode: 229 });
    expect(legacy.defaultPrevented).toBe(false);
    expect(sent).toHaveLength(1);
    const mobile = beforeInput(textarea, "insertText", "a");
    expect(mobile.defaultPrevented).toBe(true);
    expect(sent.at(-1)).toEqual({ kind: "text", text: "a" });

    // Ctrl gives the desktop a key press; a Latin-1 character keeps its
    // Latin-1 keysym instead of the Unicode range.
    sent.length = 0;
    const modified = pressKey(textarea, "keydown", "é", "KeyE", { ctrlKey: true });
    expect(modified.defaultPrevented).toBe(true);
    expect(sent).toEqual([{ kind: "key", keysym: 0xe9, pressed: true }]);
    pressKey(textarea, "keyup", "é", "KeyE");
    expect(sent.at(-1)).toEqual({ kind: "key", keysym: 0xe9, pressed: false });

    // A higher character under Ctrl uses the Unicode keysym range.
    sent.length = 0;
    const higher = pressKey(textarea, "keydown", "你", "KeyN", { ctrlKey: true });
    expect(higher.defaultPrevented).toBe(true);
    expect(sent).toEqual([{ kind: "key", keysym: 0x01004f60, pressed: true }]);
    pressKey(textarea, "keyup", "你", "KeyN");

    // Shift alone is a character, not a modifier: shifted punctuation and
    // accented letters travel as text so the desktop's layout sees them.
    for (const key of ["É", "Ü", "？"]) {
      sent.length = 0;
      const shifted = pressKey(textarea, "keydown", key, "KeyE", { shiftKey: true });
      expect(shifted.defaultPrevented, key).toBe(false);
      beforeInput(textarea, "insertText", key);
      expect(sent.at(-1), key).toEqual({ kind: "text", text: key });
    }
  });

  it("sends committed IME text once and discards the unfinished composition", () => {
    const { textarea, sent } = ready();
    composition(textarea, "compositionstart");
    composition(textarea, "compositionupdate", "ni");
    const composingKey = pressKey(textarea, "keydown", "a", "KeyA", { composing: true });
    expect(composingKey.defaultPrevented).toBe(false);
    textarea.value = ANCHOR + "ni";
    const during = beforeInput(textarea, "insertText", "ni");
    expect(during.defaultPrevented).toBe(false);
    inputEvent(textarea);
    expect(sent).toEqual([]);

    composition(textarea, "compositionend", "你好");
    expect(sent).toEqual([{ kind: "text", text: "你好" }]);
    expect(textarea.value).toBe(ANCHOR);
    // The input event the browser fires for the same commit must not send it
    // again.
    textarea.value = ANCHOR + "你好";
    inputEvent(textarea);
    expect(sent).toEqual([{ kind: "text", text: "你好" }]);
    textarea.value = ANCHOR + "next";
    inputEvent(textarea);
    expect(sent.at(-1)).toEqual({ kind: "text", text: "next" });

    // A commit with no text resets the sentinel and sends nothing.
    sent.length = 0;
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "");
    expect(sent).toEqual([]);
    expect(textarea.value).toBe(ANCHOR);
  });

  it("turns beforeinput edits, line breaks, and deletes into text or keys", () => {
    const { textarea, sent } = ready();
    for (const [inputType, data] of [
      ["insertText", "hi"],
      ["insertReplacementText", "yo"],
      ["insertFromPaste", "pasted"],
      ["insertFromDrop", "dropped"],
    ] as const) {
      sent.length = 0;
      const event = beforeInput(textarea, inputType, data);
      expect(event.defaultPrevented).toBe(true);
      expect(sent).toEqual([{ kind: "text", text: data }]);
      expect(textarea.value).toBe(ANCHOR);
    }
    // A browser that names no data and offers no transfer leaves the edit to
    // its default action; the following input event delivers it.
    sent.length = 0;
    const deferred = beforeInput(textarea, "insertText", null);
    expect(deferred.defaultPrevented).toBe(false);
    expect(sent).toEqual([]);
    textarea.value = ANCHOR + "typed";
    inputEvent(textarea);
    expect(sent).toEqual([{ kind: "text", text: "typed" }]);
    expect(textarea.value).toBe(ANCHOR);

    // Safari's paste or replacement can carry the text on dataTransfer while
    // data is null; that text is prevented and sent once.
    sent.length = 0;
    const transfer = beforeInput(textarea, "insertFromPaste", null, {
      getData: (type) => (type === "text/plain" ? "from transfer" : ""),
    });
    expect(transfer.defaultPrevented).toBe(true);
    expect(sent).toEqual([{ kind: "text", text: "from transfer" }]);
    expect(textarea.value).toBe(ANCHOR);

    // An empty transfer still leaves the edit and its input fallback alone,
    // even when the input type normally completes its own cycle.
    sent.length = 0;
    const emptyTransfer = beforeInput(textarea, "insertReplacementText", null, {
      getData: () => "",
    });
    expect(emptyTransfer.defaultPrevented).toBe(false);
    expect(sent).toEqual([]);
    textarea.value = ANCHOR + "replaced";
    inputEvent(textarea);
    expect(sent).toEqual([{ kind: "text", text: "replaced" }]);
    expect(textarea.value).toBe(ANCHOR);

    for (const inputType of ["insertLineBreak", "insertParagraph"]) {
      sent.length = 0;
      const event = beforeInput(textarea, inputType, null);
      expect(event.defaultPrevented).toBe(true);
      expect(sent).toEqual([
        { kind: "key", keysym: 0xff0d, pressed: true },
        { kind: "key", keysym: 0xff0d, pressed: false },
      ]);
      expect(textarea.value).toBe(ANCHOR);
    }
    // The sentinel gives an empty Backspace something to delete, so the
    // browser still reports it, and every deletion keeps the sentinel.
    for (const [inputType, keysym] of [
      ["deleteContentBackward", 0xff08],
      ["deleteContentForward", 0xffff],
      ["deleteWordBackward", 0xff08],
      ["deleteWordForward", 0xffff],
      ["deleteByCut", 0xff08],
    ] as const) {
      sent.length = 0;
      const event = beforeInput(textarea, inputType, null);
      expect(event.defaultPrevented).toBe(true);
      expect(sent).toEqual([
        { kind: "key", keysym, pressed: true },
        { kind: "key", keysym, pressed: false },
      ]);
      expect(textarea.value).toBe(ANCHOR);
    }

    // A keydown already sent this input as a key; its beforeinput is ignored.
    sent.length = 0;
    const keydown = pressKey(textarea, "keydown", "a", "KeyA");
    expect(keydown.defaultPrevented).toBe(true);
    expect(sent).toEqual([{ kind: "key", keysym: 0x61, pressed: true }]);
    sent.length = 0;
    const duplicate = beforeInput(textarea, "insertText", "a");
    expect(duplicate.defaultPrevented).toBe(true);
    expect(sent).toEqual([]);
  });

  it("falls back to input events when a browser has no beforeinput", () => {
    const { textarea, sent } = ready();
    textarea.value = ANCHOR + "mobile";
    inputEvent(textarea);
    expect(sent).toEqual([{ kind: "text", text: "mobile" }]);
    expect(textarea.value).toBe(ANCHOR);
    // The field is now only the sentinel: nothing new to send.
    inputEvent(textarea);
    expect(sent).toHaveLength(1);
    // A beforeinput that already sent and reset the field is not repeated.
    beforeInput(textarea, "insertText", "once");
    inputEvent(textarea);
    expect(sent).toEqual([
      { kind: "text", text: "mobile" },
      { kind: "text", text: "once" },
    ]);
  });

  it("normalizes Windows line endings to newlines for every text path", async () => {
    const { text, textarea, sent } = ready();
    // A paste event from a Windows clipboard.
    pasteEvent(textarea, "a\r\nb\rc\n");
    expect(sent.at(-1)).toEqual({ kind: "text", text: "a\nb\nc\n" });

    // A paste or drop beforeinput, and an input method's commit.
    beforeInput(textarea, "insertFromPaste", "a\r\nb");
    expect(sent.at(-1)).toEqual({ kind: "text", text: "a\nb" });
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "a\r\nb\r");
    expect(sent.at(-1)).toEqual({ kind: "text", text: "a\nb\n" });
    // The browser's input event for the same commit is consumed.
    inputEvent(textarea);
    await Promise.resolve();

    // An input fallback without beforeinput, and an explicit clipboard read.
    textarea.value = ANCHOR + "a\rb";
    inputEvent(textarea);
    expect(sent.at(-1)).toEqual({ kind: "text", text: "a\nb" });
    vi.stubGlobal("navigator", {
      clipboard: { readText: async () => "a\r\nb\r" },
    });
    text.paste();
    await Promise.resolve();
    expect(sent.at(-1)).toEqual({ kind: "text", text: "a\nb\n" });

    // Tabs and ordinary newlines are untouched.
    beforeInput(textarea, "insertFromPaste", "a\t\nb\r\nc");
    expect(sent.at(-1)).toEqual({ kind: "text", text: "a\t\nb\nc" });
  });

  it("pastes clipboard text explicitly, from a paste event, or with Ctrl+Shift+V", async () => {
    const { textarea, sent, escapeHatch } = ready();
    const paste = pasteEvent(textarea, "hello");
    expect(paste.defaultPrevented).toBe(true);
    expect(sent).toEqual([{ kind: "text", text: "hello" }]);
    expect(textarea.value).toBe(ANCHOR);
    pasteEvent(textarea, "");
    expect(sent).toHaveLength(1);

    vi.stubGlobal("navigator", {
      clipboard: { readText: vi.fn(async () => "clip") },
    });
    // Physical Ctrl and Shift are already down on the desktop from their own
    // keydowns. The explicit shortcut raises them before reading the clipboard.
    sent.length = 0;
    pressKey(textarea, "keydown", "Control", "ControlLeft");
    pressKey(textarea, "keydown", "Shift", "ShiftLeft");
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe3, pressed: true },
      { kind: "key", keysym: 0xffe1, pressed: true },
    ]);
    sent.length = 0;
    const shortcut = pressKey(textarea, "keydown", "v", "KeyV", { ctrlKey: true, shiftKey: true });
    expect(shortcut.defaultPrevented).toBe(true);
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe3, pressed: false },
      { kind: "key", keysym: 0xffe1, pressed: false },
    ]);
    await Promise.resolve();
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe3, pressed: false },
      { kind: "key", keysym: 0xffe1, pressed: false },
      { kind: "text", text: "clip" },
      { kind: "key", keysym: 0xffe3, pressed: true },
      { kind: "key", keysym: 0xffe1, pressed: true },
    ]);
    // The held modifiers are back down for the next chord, and their keyups
    // release them as usual.
    sent.length = 0;
    pressKey(textarea, "keydown", "c", "KeyC", { ctrlKey: true, shiftKey: true });
    expect(sent).toEqual([{ kind: "key", keysym: 0x63, pressed: true }]);
    sent.length = 0;
    pressKey(textarea, "keyup", "c", "KeyC", { ctrlKey: true, shiftKey: true });
    pressKey(textarea, "keyup", "Shift", "ShiftLeft");
    pressKey(textarea, "keyup", "Control", "ControlLeft");
    expect(sent).toEqual([
      { kind: "key", keysym: 0x63, pressed: false },
      { kind: "key", keysym: 0xffe1, pressed: false },
      { kind: "key", keysym: 0xffe3, pressed: false },
    ]);

    // Cmd+Shift+V with no physical modifier keys sends only the text.
    sent.length = 0;
    const metaShortcut = pressKey(textarea, "keydown", "V", "KeyV", {
      metaKey: true,
      shiftKey: true,
    });
    expect(metaShortcut.defaultPrevented).toBe(true);
    await Promise.resolve();
    expect(sent).toEqual([{ kind: "text", text: "clip" }]);

    // The escape hatch is local: the key never reaches the desktop.
    sent.length = 0;
    const escapeKey = pressKey(textarea, "keydown", "Escape", "Escape", {
      ctrlKey: true,
      altKey: true,
    });
    expect(escapeKey.defaultPrevented).toBe(true);
    expect(escapeHatch).toHaveBeenCalledTimes(1);
    expect(sent).toEqual([]);
  });

  it("reports an unavailable or refused clipboard and unsupported text", async () => {
    const { text, sent, errors, setCapabilities } = ready();
    vi.stubGlobal("navigator", { clipboard: undefined });
    text.paste();
    expect(errors).toEqual(["clipboard"]);

    vi.stubGlobal("navigator", {
      clipboard: { readText: () => Promise.reject(new Error("denied")) },
    });
    text.paste();
    await Promise.resolve();
    expect(errors).toEqual(["clipboard", "clipboard"]);
    expect(sent).toEqual([]);

    vi.stubGlobal("navigator", {
      clipboard: { readText: async () => "clip" },
    });
    setCapabilities({ ...CAPABILITIES, text: false });
    text.paste();
    await Promise.resolve();
    expect(errors).toEqual(["clipboard", "clipboard", "text_unsupported"]);
    expect(sent).toEqual([]);

    setCapabilities(CAPABILITIES);
    text.paste();
    await Promise.resolve();
    expect(sent).toEqual([{ kind: "text", text: "clip" }]);
  });

  it("gates text on the Space's capabilities while physical keys still work", async () => {
    const { textarea, sent, errors, setCapabilities } = ready();
    setCapabilities({ ...CAPABILITIES, text: false });
    const insert = beforeInput(textarea, "insertText", "你");
    expect(insert.defaultPrevented).toBe(true);
    expect(sent).toEqual([]);
    expect(errors).toEqual(["text_unsupported"]);
    textarea.value = ANCHOR + "raw";
    inputEvent(textarea);
    expect(sent).toEqual([]);
    expect(errors).toEqual(["text_unsupported", "text_unsupported"]);
    pasteEvent(textarea, "clip");
    expect(errors).toEqual(["text_unsupported", "text_unsupported", "text_unsupported"]);
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "好");
    expect(sent).toEqual([]);
    // An input method commit reports unsupported text instead of dropping it
    // silently.
    expect(errors).toEqual([
      "text_unsupported",
      "text_unsupported",
      "text_unsupported",
      "text_unsupported",
    ]);
    expect(textarea.value).toBe(ANCHOR);

    await Promise.resolve();
    setCapabilities(CAPABILITIES);
    beforeInput(textarea, "insertText", "好");
    expect(sent).toEqual([{ kind: "text", text: "好" }]);
    sent.length = 0;
    pressKey(textarea, "keydown", "a", "KeyA");
    expect(sent).toEqual([{ kind: "key", keysym: 0x61, pressed: true }]);
    pressKey(textarea, "keyup", "a", "KeyA");
  });

  it("applies sticky modifiers to the next key, text, or strip tap, and keeps locked ones", () => {
    const shift = 0xffe1;
    const { text, textarea, sent, modifiers } = ready();
    text.toggleModifier(shift);
    expect(sent).toEqual([{ kind: "key", keysym: shift, pressed: true }]);
    expect(modifiers.at(-1)).toEqual([{ keysym: shift, locked: false }]);
    text.toggleModifier(shift);
    expect(sent.at(-1)).toEqual({ kind: "key", keysym: shift, pressed: false });
    expect(modifiers.at(-1)).toEqual([]);

    // A one-shot modifier goes back up right after the key goes down.
    sent.length = 0;
    text.toggleModifier(shift);
    sent.length = 0;
    pressKey(textarea, "keydown", "a", "KeyA");
    expect(sent).toEqual([
      { kind: "key", keysym: 0x61, pressed: true },
      { kind: "key", keysym: shift, pressed: false },
    ]);
    pressKey(textarea, "keyup", "a", "KeyA");
    expect(modifiers.at(-1)).toEqual([]);

    // A physical modifier does not consume the sticky one; the next key does.
    text.toggleModifier(0xffe9);
    sent.length = 0;
    pressKey(textarea, "keydown", "Shift", "ShiftLeft");
    expect(sent).toEqual([{ kind: "key", keysym: 0xffe1, pressed: true }]);
    expect(modifiers.at(-1)).toEqual([{ keysym: 0xffe9, locked: false }]);
    pressKey(textarea, "keyup", "Shift", "ShiftLeft");
    sent.length = 0;
    pressKey(textarea, "keydown", "b", "KeyB");
    expect(sent).toEqual([
      { kind: "key", keysym: 0x62, pressed: true },
      { kind: "key", keysym: 0xffe9, pressed: false },
    ]);
    pressKey(textarea, "keyup", "b", "KeyB");

    // Text raises a one-shot modifier first, then clears and reports it.
    text.toggleModifier(0xffe3);
    sent.length = 0;
    beforeInput(textarea, "insertText", "é");
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe3, pressed: false },
      { kind: "text", text: "é" },
    ]);
    expect(modifiers.at(-1)).toEqual([]);

    // A strip tap consumes one after the tap.
    text.toggleModifier(shift);
    sent.length = 0;
    text.sendKey(0xff52);
    expect(sent).toEqual([
      { kind: "key", keysym: 0xff52, pressed: true },
      { kind: "key", keysym: 0xff52, pressed: false },
      { kind: "key", keysym: shift, pressed: false },
    ]);

    // A locked modifier stays down across keys and taps until toggled off.
    sent.length = 0;
    text.toggleModifier(0xffe3);
    sent.length = 0;
    text.lockModifier(0xffe3);
    expect(sent).toEqual([]);
    expect(modifiers.at(-1)).toEqual([{ keysym: 0xffe3, locked: true }]);
    pressKey(textarea, "keydown", "c", "KeyC");
    expect(sent).toEqual([{ kind: "key", keysym: 0x63, pressed: true }]);
    pressKey(textarea, "keyup", "c", "KeyC");
    sent.length = 0;
    text.sendKey(0xff52);
    expect(sent).toEqual([
      { kind: "key", keysym: 0xff52, pressed: true },
      { kind: "key", keysym: 0xff52, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([{ keysym: 0xffe3, locked: true }]);
    // A single character under a locked modifier is a real chord: the key
    // taps with the locked modifier still down, and the modifier stays locked.
    sent.length = 0;
    beforeInput(textarea, "insertText", "x");
    expect(sent).toEqual([
      { kind: "key", keysym: 0x78, pressed: true },
      { kind: "key", keysym: 0x78, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([{ keysym: 0xffe3, locked: true }]);
    // A multi-character input method commit still raises the locked modifier
    // for the injection and puts it back down afterwards.
    sent.length = 0;
    beforeInput(textarea, "insertText", "xy");
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe3, pressed: false },
      { kind: "text", text: "xy" },
      { kind: "key", keysym: 0xffe3, pressed: true },
    ]);
    expect(modifiers.at(-1)).toEqual([{ keysym: 0xffe3, locked: true }]);
    text.toggleModifier(0xffe3);
    expect(sent.at(-1)).toEqual({ kind: "key", keysym: 0xffe3, pressed: false });
    expect(modifiers.at(-1)).toEqual([]);
  });

  it("releases held keys and sticky modifiers on blur, disable, hidden, and destroy", () => {
    const { host, text, textarea, sent, modifiers } = ready();
    text.focus();
    pressKey(textarea, "keydown", "Shift", "ShiftLeft");
    text.toggleModifier(0xffe9);
    sent.length = 0;
    text.blur();
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe1, pressed: false },
      { kind: "key", keysym: 0xffe9, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([]);

    pressKey(textarea, "keydown", "Shift", "ShiftLeft");
    text.toggleModifier(0xffe9);
    sent.length = 0;
    text.setEnabled(false);
    expect(textarea.disabled).toBe(true);
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe1, pressed: false },
      { kind: "key", keysym: 0xffe9, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([]);

    text.setEnabled(true);
    pressKey(textarea, "keydown", "Shift", "ShiftLeft");
    text.toggleModifier(0xffe9);
    sent.length = 0;
    hidePage();
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe1, pressed: false },
      { kind: "key", keysym: 0xffe9, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([]);

    pressKey(textarea, "keydown", "Shift", "ShiftLeft");
    text.toggleModifier(0xffe9);
    sent.length = 0;
    text.destroy();
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe1, pressed: false },
      { kind: "key", keysym: 0xffe9, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([]);
    expect(host.querySelector("textarea")).toBeNull();
    pressKey(textarea, "keydown", "a", "KeyA");
    expect(sent).toHaveLength(2);
  });

  it("ignores typing while the viewer does not hold the screen", () => {
    const { text, textarea, sent, modifiers, errors, setControlled } = ready();
    setControlled(false);
    pressKey(textarea, "keydown", "a", "KeyA");
    const insert = beforeInput(textarea, "insertText", "x");
    const paste = pasteEvent(textarea, "clip");
    textarea.value = ANCHOR + "y";
    inputEvent(textarea);
    text.toggleModifier(0xffe1);
    text.sendKey(0xff52);
    expect(sent).toEqual([]);
    expect(modifiers).toEqual([]);
    expect(errors).toEqual([]);
    expect(insert.defaultPrevented).toBe(false);
    expect(paste.defaultPrevented).toBe(false);

    setControlled(true);
    pressKey(textarea, "keydown", "b", "KeyB");
    expect(sent).toEqual([{ kind: "key", keysym: 0x62, pressed: true }]);
    pressKey(textarea, "keyup", "b", "KeyB");
  });
});

describe("real browser input sequences", () => {
  it("turns a sticky modifier and one character into a real chord while paste and IME text stay text", () => {
    const { text, textarea, sent, modifiers } = ready();
    // Ctrl + a soft keyboard's "c" is Ctrl+C: the key taps with Ctrl held and
    // the one-shot modifier goes back up.
    text.toggleModifier(0xffe3);
    sent.length = 0;
    beforeInput(textarea, "insertText", "c");
    expect(sent).toEqual([
      { kind: "key", keysym: 0x63, pressed: true },
      { kind: "key", keysym: 0x63, pressed: false },
      { kind: "key", keysym: 0xffe3, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([]);

    // Alt with a strip tap is Alt+Tab.
    text.toggleModifier(0xffe9);
    sent.length = 0;
    text.sendKey(0xff09);
    expect(sent).toEqual([
      { kind: "key", keysym: 0xff09, pressed: true },
      { kind: "key", keysym: 0xff09, pressed: false },
      { kind: "key", keysym: 0xffe9, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([]);

    // A paste under a sticky modifier raises it first and sends text.
    text.toggleModifier(0xffe3);
    sent.length = 0;
    beforeInput(textarea, "insertFromPaste", "abc");
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe3, pressed: false },
      { kind: "text", text: "abc" },
    ]);
    expect(modifiers.at(-1)).toEqual([]);

    // A multi-character input method commit is text, not a chord.
    text.toggleModifier(0xffe3);
    sent.length = 0;
    beforeInput(textarea, "insertText", "ab");
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe3, pressed: false },
      { kind: "text", text: "ab" },
    ]);
    expect(modifiers.at(-1)).toEqual([]);

    // A single-character composition commit is a chord too: Gboard types a
    // single Latin letter through a composition cycle.
    text.toggleModifier(0xffe3);
    sent.length = 0;
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "c");
    expect(sent).toEqual([
      { kind: "key", keysym: 0x63, pressed: true },
      { kind: "key", keysym: 0x63, pressed: false },
      { kind: "key", keysym: 0xffe3, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([]);
    inputEvent(textarea);
  });

  it("turns a Gboard composition under sticky Ctrl into a chord while CJK stays text", () => {
    const { text, textarea, sent, modifiers } = ready();
    // Sticky Ctrl is already down from the toolbar; Gboard routes a single
    // Latin letter through compositionstart, insertCompositionText, input, and
    // compositionend.
    text.toggleModifier(0xffe3);
    expect(sent).toEqual([{ kind: "key", keysym: 0xffe3, pressed: true }]);
    sent.length = 0;
    composition(textarea, "compositionstart");
    composition(textarea, "compositionupdate", "c");
    textarea.value = ANCHOR + "c";
    const composing = beforeInput(textarea, "insertCompositionText", "c");
    expect(composing.defaultPrevented).toBe(false);
    inputEvent(textarea);
    expect(sent).toEqual([]);
    composition(textarea, "compositionend", "c");
    expect(sent).toEqual([
      { kind: "key", keysym: 0x63, pressed: true },
      { kind: "key", keysym: 0x63, pressed: false },
      { kind: "key", keysym: 0xffe3, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([]);
    // The follow-up input event for the commit is consumed.
    textarea.value = ANCHOR + "c";
    inputEvent(textarea);
    expect(sent).toHaveLength(3);

    // A CJK or multi-character commit is text: one-shot modifiers lift first.
    text.toggleModifier(0xffe3);
    sent.length = 0;
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "你好");
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe3, pressed: false },
      { kind: "text", text: "你好" },
    ]);
    expect(modifiers.at(-1)).toEqual([]);

    // A locked modifier returns after the text, and a single-character commit
    // under it is still a chord that keeps it locked.
    text.lockModifier(0xffe3);
    sent.length = 0;
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "ni hao");
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe3, pressed: false },
      { kind: "text", text: "ni hao" },
      { kind: "key", keysym: 0xffe3, pressed: true },
    ]);
    expect(modifiers.at(-1)).toEqual([{ keysym: 0xffe3, locked: true }]);
    sent.length = 0;
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "x");
    expect(sent).toEqual([
      { kind: "key", keysym: 0x78, pressed: true },
      { kind: "key", keysym: 0x78, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([{ keysym: 0xffe3, locked: true }]);
    text.toggleModifier(0xffe3);
    expect(sent.at(-1)).toEqual({ kind: "key", keysym: 0xffe3, pressed: false });

    // Without a sticky modifier a single-letter composition stays text.
    sent.length = 0;
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "c");
    expect(sent).toEqual([{ kind: "text", text: "c" }]);
    inputEvent(textarea);

    // A single ASCII insertCompositionText without a composition session is
    // the same chord under a sticky modifier.
    text.toggleModifier(0xffe3);
    sent.length = 0;
    const commit = beforeInput(textarea, "insertCompositionText", "a");
    expect(commit.defaultPrevented).toBe(true);
    expect(sent).toEqual([
      { kind: "key", keysym: 0x61, pressed: true },
      { kind: "key", keysym: 0x61, pressed: false },
      { kind: "key", keysym: 0xffe3, pressed: false },
    ]);
    expect(modifiers.at(-1)).toEqual([]);

    // A multi-character insertCompositionText commit under a sticky modifier
    // raises it and travels as text.
    text.toggleModifier(0xffe3);
    sent.length = 0;
    const multi = beforeInput(textarea, "insertCompositionText", "你好");
    expect(multi.defaultPrevented).toBe(true);
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffe3, pressed: false },
      { kind: "text", text: "你好" },
    ]);
    expect(modifiers.at(-1)).toEqual([]);
  });

  it("treats a sticky single-character composition as a chord even without text input", () => {
    const { text, textarea, sent, errors, modifiers, setCapabilities } = ready();
    setCapabilities({ ...CAPABILITIES, text: false });
    text.toggleModifier(0xffe3);
    sent.length = 0;
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "c");
    // A fixed key is a chord, not text, so the missing text path does not
    // matter and the one-shot modifier is consumed.
    expect(sent).toEqual([
      { kind: "key", keysym: 0x63, pressed: true },
      { kind: "key", keysym: 0x63, pressed: false },
      { kind: "key", keysym: 0xffe3, pressed: false },
    ]);
    expect(errors).toEqual([]);
    expect(modifiers.at(-1)).toEqual([]);

    // A multi-character commit has no fixed key and reports the missing path.
    text.toggleModifier(0xffe3);
    sent.length = 0;
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "好");
    expect(sent).toEqual([]);
    expect(errors).toEqual(["text_unsupported"]);
    expect(modifiers.at(-1)).toEqual([{ keysym: 0xffe3, locked: false }]);
  });

  it("swallows Safari's composition deletions instead of sending Backspace", async () => {
    const { textarea, sent } = ready();
    for (const inputType of ["deleteByComposition", "deleteCompositionText"]) {
      composition(textarea, "compositionstart");
      composition(textarea, "compositionend", "好");
      sent.length = 0;
      const event = beforeInput(textarea, inputType, null);
      expect(event.defaultPrevented, inputType).toBe(true);
      expect(sent, inputType).toEqual([]);
      expect(textarea.value).toBe(ANCHOR);
    }
    // Once the commit guard expires, the same types still name composition
    // cleanup rather than a desktop Backspace.
    await new Promise((resolve) => setTimeout(resolve, 0));
    sent.length = 0;
    for (const inputType of ["deleteByComposition", "deleteCompositionText"]) {
      const event = beforeInput(textarea, inputType, null);
      expect(event.defaultPrevented, inputType).toBe(true);
      expect(sent, inputType).toEqual([]);
      expect(textarea.value).toBe(ANCHOR);
    }
    // An input-only composition deletion that removed the sentinel is not an
    // empty Backspace either.
    textarea.value = "";
    inputEvent(textarea, "deleteByComposition");
    expect(sent).toEqual([]);
    expect(textarea.value).toBe(ANCHOR);

    // A real deletion still sends Backspace.
    beforeInput(textarea, "deleteContentBackward", null);
    expect(sent).toEqual([
      { kind: "key", keysym: 0xff08, pressed: true },
      { kind: "key", keysym: 0xff08, pressed: false },
    ]);
  });

  it("does not hold a consumed guard after a pure modifier keydown", () => {
    const { textarea, sent } = ready();
    for (const [key, code, keysym] of [
      ["Shift", "ShiftLeft", 0xffe1],
      ["Control", "ControlLeft", 0xffe3],
      ["Alt", "AltLeft", 0xffe9],
      ["Meta", "MetaLeft", 0xffeb],
    ] as const) {
      sent.length = 0;
      pressKey(textarea, "keydown", key, code);
      expect(sent, key).toEqual([{ kind: "key", keysym, pressed: true }]);
      // The modifier has no text edit of its own; the next character arriving
      // through beforeinput is delivered instead of being swallowed.
      const insert = beforeInput(textarea, "insertText", "a");
      expect(insert.defaultPrevented, key).toBe(true);
      expect(sent.at(-1), key).toEqual({ kind: "text", text: "a" });
      pressKey(textarea, "keyup", key, code);
    }
  });

  it("turns a deleted sentinel into Backspace on the input fallback", () => {
    const { textarea, sent } = ready();
    // A phone Backspace on an empty field removes the sentinel and fires only
    // an input event; the desktop still gets Backspace and the field resets.
    textarea.value = "";
    inputEvent(textarea);
    expect(sent).toEqual([
      { kind: "key", keysym: 0xff08, pressed: true },
      { kind: "key", keysym: 0xff08, pressed: false },
    ]);
    expect(textarea.value).toBe(ANCHOR);

    // An input event with the sentinel intact but no text sends nothing.
    sent.length = 0;
    inputEvent(textarea);
    expect(sent).toEqual([]);

    // A replacement that removes the sentinel but carries text still sends
    // the text, not a Backspace.
    textarea.value = "hello";
    inputEvent(textarea);
    expect(sent).toEqual([{ kind: "text", text: "hello" }]);
    expect(textarea.value).toBe(ANCHOR);
  });

  it("consumes one keydown's input cycle and does not swallow the next key", () => {
    const { textarea, sent } = ready();
    const down = pressKey(textarea, "keydown", "a", "KeyA");
    expect(down.defaultPrevented).toBe(true);
    expect(sent).toEqual([{ kind: "key", keysym: 0x61, pressed: true }]);
    sent.length = 0;

    // The beforeinput and input of the same native key are suppressed.
    const duplicate = beforeInput(textarea, "insertText", "a");
    expect(duplicate.defaultPrevented).toBe(true);
    expect(sent).toEqual([]);
    textarea.value = ANCHOR + "a";
    inputEvent(textarea);
    expect(sent).toEqual([]);
    expect(textarea.value).toBe(ANCHOR);

    // The guard was consumed exactly once, so the next text is not swallowed.
    beforeInput(textarea, "insertText", "b");
    expect(sent).toEqual([{ kind: "text", text: "b" }]);
    pressKey(textarea, "keyup", "a", "KeyA");
  });

  it("clears the keydown guard on the next macrotask when no input follows", async () => {
    const { textarea, sent } = ready();
    pressKey(textarea, "keydown", "a", "KeyA");
    sent.length = 0;
    // The keydown was prevented, so the browser never fires beforeinput or
    // input for it. The guard must expire on its own before the next key.
    await new Promise((resolve) => setTimeout(resolve, 0));
    beforeInput(textarea, "insertText", "b");
    expect(sent).toEqual([{ kind: "text", text: "b" }]);

    // The same guard for a composition commit expires with its macrotask.
    sent.length = 0;
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "好");
    await new Promise((resolve) => setTimeout(resolve, 0));
    sent.length = 0;
    textarea.value = ANCHOR + "x";
    inputEvent(textarea);
    expect(sent).toEqual([{ kind: "text", text: "x" }]);
  });

  it("does not send a non-cancelable beforeinput and its input event twice", () => {
    const { textarea, sent } = ready();
    const event = new Event("beforeinput", { bubbles: true, cancelable: false });
    Object.defineProperty(event, "inputType", { value: "insertText" });
    Object.defineProperty(event, "data", { value: "é" });
    Object.defineProperty(event, "isComposing", { value: false });
    textarea.dispatchEvent(event);
    expect(sent).toEqual([{ kind: "text", text: "é" }]);

    sent.length = 0;
    textarea.value = ANCHOR + "é";
    inputEvent(textarea);
    expect(sent).toEqual([]);
    expect(textarea.value).toBe(ANCHOR);

    // The next real input is not swallowed.
    textarea.value = ANCHOR + "x";
    inputEvent(textarea);
    expect(sent).toEqual([{ kind: "text", text: "x" }]);

    // A replacement beforeinput consumes its own input event the same way.
    sent.length = 0;
    beforeInput(textarea, "insertReplacementText", "yo");
    expect(sent).toEqual([{ kind: "text", text: "yo" }]);
    textarea.value = ANCHOR + "yo";
    inputEvent(textarea);
    expect(sent).toHaveLength(1);
    expect(textarea.value).toBe(ANCHOR);
  });

  it("swallows Safari's confirming Enter right after a composition", () => {
    let time = 1000;
    const clock = vi.spyOn(performance, "now").mockImplementation(() => time);
    const { textarea, sent } = ready();
    composition(textarea, "compositionstart");
    composition(textarea, "compositionend", "好");
    expect(sent).toEqual([{ kind: "text", text: "好" }]);
    sent.length = 0;

    // Safari fires Enter to confirm the composition; it is not a remote key.
    const confirming = pressKey(textarea, "keydown", "Enter", "Enter");
    expect(confirming.defaultPrevented).toBe(true);
    expect(sent).toEqual([]);

    // A real Enter after the guard window reaches the desktop.
    time += 100;
    pressKey(textarea, "keydown", "Enter", "Enter");
    expect(sent).toEqual([{ kind: "key", keysym: 0xff0d, pressed: true }]);
    pressKey(textarea, "keyup", "Enter", "Enter");
    expect(sent.at(-1)).toEqual({ kind: "key", keysym: 0xff0d, pressed: false });
    clock.mockRestore();
  });

  it("keys the held-key map by code or key so virtual keyboards keep keys apart", () => {
    const { textarea, sent } = ready();
    pressKey(textarea, "keydown", "a", "");
    expect(sent).toEqual([{ kind: "key", keysym: 0x61, pressed: true }]);
    // Auto-repeat of the same key sends nothing new.
    pressKey(textarea, "keydown", "a", "", { repeat: true });
    expect(sent).toHaveLength(1);
    // A second virtual key with no code neither overwrites nor releases "a".
    pressKey(textarea, "keydown", "b", "");
    expect(sent.at(-1)).toEqual({ kind: "key", keysym: 0x62, pressed: true });
    sent.length = 0;
    pressKey(textarea, "keyup", "a", "");
    expect(sent).toEqual([{ kind: "key", keysym: 0x61, pressed: false }]);
    pressKey(textarea, "keyup", "b", "");
    expect(sent.at(-1)).toEqual({ kind: "key", keysym: 0x62, pressed: false });
  });

  it("releases held non-modifier keys when macOS Meta lifts", () => {
    const { textarea, sent } = ready();
    pressKey(textarea, "keydown", "Shift", "ShiftLeft");
    pressKey(textarea, "keydown", "Meta", "MetaLeft");
    pressKey(textarea, "keydown", "a", "KeyA");
    expect(sent.at(-1)).toEqual({ kind: "key", keysym: 0x61, pressed: true });
    sent.length = 0;

    pressKey(textarea, "keyup", "Meta", "MetaLeft");
    expect(sent).toEqual([
      { kind: "key", keysym: 0xffeb, pressed: false },
      { kind: "key", keysym: 0x61, pressed: false },
    ]);
    // The held modifier is not released until its own keyup.
    sent.length = 0;
    pressKey(textarea, "keyup", "Shift", "ShiftLeft");
    expect(sent).toEqual([{ kind: "key", keysym: 0xffe1, pressed: false }]);
    // A keyup that arrives late for the already-released key sends nothing.
    sent.length = 0;
    pressKey(textarea, "keyup", "a", "KeyA");
    expect(sent).toEqual([]);
  });
});
