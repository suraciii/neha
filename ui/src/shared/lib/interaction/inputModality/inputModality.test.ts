import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { installInputModality, resetInputModality } from "./inputModality";

type Start = "pointer" | "keyboard";

function mode(): string | undefined {
  return document.documentElement.dataset.inputModality;
}

function keydown(
  target: EventTarget,
  init: KeyboardEventInit & { keyCode?: number } = {},
): KeyboardEvent {
  const { keyCode, ...rest } = init;
  const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, ...rest });
  if (keyCode !== undefined) Object.defineProperty(event, "keyCode", { value: keyCode });
  if (rest.isComposing) Object.defineProperty(event, "isComposing", { value: true });
  target.dispatchEvent(event);
  return event;
}

function pointer(type: "pointerdown" | "mousedown" | "touchstart", target: EventTarget): void {
  target.dispatchEvent(new Event(type, { bubbles: true, cancelable: true }));
}

function element<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  attributes: Record<string, string> = {},
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) node.setAttribute(name, value);
  document.body.append(node);
  return node;
}

function startIn(start: Start): void {
  if (start === "keyboard") keydown(document.body, { key: "Escape" });
  else pointer("pointerdown", document.body);
}

beforeEach(() => {
  installInputModality();
});

afterEach(() => {
  resetInputModality();
  document.body.replaceChildren();
});

describe("input modality tracker", () => {
  it("installs once, starts in pointer mode, and resets cleanly", () => {
    expect(mode()).toBe("pointer");

    installInputModality();
    keydown(document.body, { key: "Escape" });
    expect(mode()).toBe("keyboard");

    resetInputModality();
    expect(mode()).toBeUndefined();

    // The aborted listeners no longer write the root attribute.
    pointer("pointerdown", document.body);
    keydown(document.body, { key: "Escape" });
    expect(mode()).toBeUndefined();

    resetInputModality();
    installInputModality();
    expect(mode()).toBe("pointer");
    keydown(document.body, { key: "Escape" });
    expect(mode()).toBe("keyboard");
  });

  it.each(["pointer", "keyboard"] as const)(
    "pointer presses switch to pointer from %s, including a repeated press and preventDefault",
    (start) => {
      const input = element("textarea");
      input.focus();
      startIn(start);

      for (const type of ["pointerdown", "mousedown", "touchstart"] as const) {
        startIn(start);
        pointer(type, input);
        expect(mode()).toBe("pointer");
      }

      startIn(start);
      input.addEventListener("pointerdown", (event) => event.preventDefault(), { once: true });
      pointer("pointerdown", input);
      expect(mode()).toBe("pointer");

      // Pressing an already focused control again still clears the keyboard state.
      keydown(input, { key: "ArrowLeft" });
      startIn(start);
      pointer("pointerdown", input);
      pointer("pointerdown", input);
      expect(mode()).toBe("pointer");
    },
  );

  it.each(["pointer", "keyboard"] as const)(
    "IME composition keys never switch the mode (start %s)",
    (start) => {
      const input = element("textarea");
      input.focus();
      startIn(start);
      const expected = start;

      keydown(input, { key: "Process", isComposing: true });
      expect(mode()).toBe(expected);

      keydown(input, { key: "Process" });
      expect(mode()).toBe(expected);

      keydown(input, { key: "Tab", keyCode: 229 });
      expect(mode()).toBe(expected);

      keydown(input, { key: "a", keyCode: 229 });
      expect(mode()).toBe(expected);

      keydown(input, { key: "Tab", isComposing: true });
      expect(mode()).toBe(expected);

      keydown(document.body, { key: "Enter", keyCode: 229 });
      expect(mode()).toBe(expected);
    },
  );

  it.each(["pointer", "keyboard"] as const)(
    "Tab and Shift+Tab switch to keyboard from any element (start %s)",
    (start) => {
      const input = element("textarea");
      const child = element("span");
      const editable = element("div", { contenteditable: "true" });
      editable.append(child);
      input.focus();
      startIn(start);

      keydown(input, { key: "Tab" });
      expect(mode()).toBe("keyboard");

      startIn(start);
      keydown(child, { key: "Tab", shiftKey: true });
      expect(mode()).toBe("keyboard");

      startIn(start);
      keydown(document.body, { key: "Tab" });
      expect(mode()).toBe("keyboard");

      startIn(start);
      keydown(editable, { key: "Tab", shiftKey: true });
      expect(mode()).toBe("keyboard");
    },
  );

  it.each(["pointer", "keyboard"] as const)(
    "editing keys inside text controls keep the current mode (start %s)",
    (start) => {
      const editable = element("div", { contenteditable: "true" });
      const child = element("span");
      const bold = element("span");
      editable.append(child, bold);
      const plaintextOnly = element("div", { contenteditable: "plaintext-only" });
      const plaintextChild = element("span");
      plaintextOnly.append(plaintextChild);
      const emptyEditable = element("div", { contenteditable: "" });
      const hosts: HTMLElement[] = [
        element("textarea"),
        ...["text", "search", "url", "tel", "email", "password", "number"].map((type) =>
          element("input", { type }),
        ),
        element("input"),
        editable,
        child,
        plaintextOnly,
        plaintextChild,
        emptyEditable,
      ];

      for (const host of hosts) {
        for (const init of [
          { key: "a" },
          { key: "ArrowLeft" },
          { key: "ArrowRight" },
          { key: "Home" },
          { key: "End" },
          { key: "Enter" },
          { key: "Backspace" },
          { key: "v", metaKey: true },
          { key: " " },
        ]) {
          startIn(start);
          keydown(host, init);
          expect(
            mode(),
            `${host.tagName}[${host.getAttribute("type") ?? ""}] ${JSON.stringify(init)}`,
          ).toBe(start);
        }
      }
    },
  );

  it("treats a nested contenteditable=false subtree as non-editing like the browser", () => {
    const editable = element("div", { contenteditable: "true" });
    const locked = element("span", { contenteditable: "false" });
    const lockedChild = element("em");
    locked.append(lockedChild);
    editable.append(locked);

    // In browsers isContentEditable is false inside the nested false host;
    // the jsdom fallback matches the nearest host's explicit false too, so
    // keys there are ordinary keyboard input rather than editing keys.
    startIn("pointer");
    keydown(locked, { key: "a" });
    expect(mode()).toBe("keyboard");
    startIn("pointer");
    keydown(lockedChild, { key: "ArrowLeft" });
    expect(mode()).toBe("keyboard");
    startIn("pointer");
    keydown(editable, { key: "a" });
    expect(mode()).toBe("pointer");
  });

  it.each(["pointer", "keyboard"] as const)(
    "ordinary keys on non-editing controls switch to keyboard (start %s)",
    (start) => {
      const hosts: HTMLElement[] = [
        element("button"),
        element("input", { type: "checkbox" }),
        element("input", { type: "radio" }),
        element("input", { type: "range" }),
        element("input", { type: "button" }),
        element("select"),
        element("div", { tabindex: "0" }),
      ];

      for (const host of hosts) {
        for (const init of [
          { key: "ArrowDown" },
          { key: "ArrowUp" },
          { key: "Home" },
          { key: "End" },
          { key: "Enter" },
          { key: " " },
          { key: "Escape" },
          { key: "a" },
        ]) {
          startIn(start);
          keydown(host, init);
          expect(mode(), `${host.tagName} ${host.getAttribute("type") ?? ""} ${init.key}`).toBe(
            "keyboard",
          );
        }
      }

      startIn(start);
      keydown(hosts[0]!, { key: "a" });
      expect(mode()).toBe("keyboard");
    },
  );

  it.each(["pointer", "keyboard"] as const)(
    "decides the editor context from composedPath()[0], not event.target (start %s)",
    (start) => {
      const input = element("textarea");
      const button = element("button");
      const editable = element("div", { contenteditable: "true" });
      const child = element("span");
      editable.append(child);
      input.focus();

      startIn(start);
      const editorFromBody = new KeyboardEvent("keydown", { key: "a", bubbles: true });
      Object.defineProperty(editorFromBody, "composedPath", {
        value: () => [input, document.body],
      });
      document.body.dispatchEvent(editorFromBody);
      expect(mode()).toBe(start);

      startIn(start);
      const childFromInput = new KeyboardEvent("keydown", { key: "a", bubbles: true });
      Object.defineProperty(childFromInput, "composedPath", {
        value: () => [child, editable, document.body],
      });
      input.dispatchEvent(childFromInput);
      expect(mode()).toBe(start);

      startIn(start);
      const buttonFromInput = new KeyboardEvent("keydown", { key: "a", bubbles: true });
      Object.defineProperty(buttonFromInput, "composedPath", {
        value: () => [button, document.body],
      });
      input.dispatchEvent(buttonFromInput);
      expect(mode()).toBe("keyboard");
    },
  );

  it("ignores script focus and focusin without a user input event", () => {
    const input = element("textarea");
    const button = element("button");

    startIn("pointer");
    input.focus();
    expect(mode()).toBe("pointer");
    button.focus();
    expect(mode()).toBe("pointer");
    button.dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
    expect(mode()).toBe("pointer");

    startIn("keyboard");
    input.focus();
    expect(mode()).toBe("keyboard");
    button.focus();
    expect(mode()).toBe("keyboard");
    button.dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
    expect(mode()).toBe("keyboard");
  });
});
