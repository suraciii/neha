import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import type { Commands, VaultEntry } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import ScreenPanel from "./ScreenPanel";
import {
  ariaButton,
  button,
  capabilities,
  current,
  inputOptions,
  live,
  opened,
  pointerEvent,
  sizeViewport,
  stubClipboard,
  stubFrames,
  touchControlled,
  useScreenPanelHooks,
  vaultEntry,
} from "./ScreenPanel.testkit";

vi.mock("../model/screen", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../model/screen")>();
  const { mockOpenScreen } = await import("./ScreenPanel.testkit");
  return { ...actual, openScreen: mockOpenScreen };
});

vi.mock("../model/input", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../model/input")>();
  const { createMockAttachInput } = await import("./ScreenPanel.testkit");
  return { ...actual, attachInput: createMockAttachInput(actual.attachInput) };
});

useScreenPanelHooks();

describe("the screen panel's text input", () => {
  it("shows paste and keyboard controls only when the Space offers text input", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    // Touch before control keeps the desktop auto-focus out of the way.
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    // The key row works without a text capability; only paste waits for it.
    expect(view.container.querySelector(".screen__paste")).toBeNull();
    expect(view.container.querySelector(".screen__keyboard")).not.toBeNull();

    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    expect(view.container.querySelector(".screen__paste")).not.toBeNull();
    expect(view.container.querySelector(".screen__keyboard")).not.toBeNull();

    pointerEvent(root, "pointerdown", "mouse");
    expect(view.container.querySelector(".screen__keyboard")).toBeNull();
    expect(view.container.querySelector(".screen__paste")).not.toBeNull();
    expect(view.container.querySelector(".screen__keys-btn")).not.toBeNull();

    // A reconnect forgets what the previous connection offered.
    flush(() => current().callbacks.onState("failed", "the screen did not start"));
    fireEvent.click(button(view, "screen__retry"));
    await waitFor(() => expect(opened.screens).toHaveLength(2));
    live();
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__paste")).toBeNull();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    expect(view.container.querySelector(".screen__paste")).not.toBeNull();
  });

  it("draws the paste tool and the arrow keys with their own icons", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "mouse");
    // The footer's paste tool carries a clipboard, not the copy glyph.
    expect(button(view, "screen__paste").querySelector("svg.icon use")?.getAttribute("href")).toBe(
      "/sprite.svg#i-clipboard",
    );

    // The phone's extended key row draws arrow keys as arrows, never as the
    // bare Unicode characters that read as letter lookalikes.
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    if (!view.container.querySelector(".screen__keys")) throw new Error("no key row");
    for (const [label, name] of [
      ["Left arrow", "arrow-left"],
      ["Up arrow", "arrow-up"],
      ["Down arrow", "arrow-down"],
      ["Right arrow", "arrow-right"],
    ] as const) {
      const key = ariaButton(view, label);
      expect(key.querySelector("svg.icon use")?.getAttribute("href")).toBe(`/sprite.svg#i-${name}`);
      expect(key.textContent).toBe("");
      expect(key.getAttribute("aria-label")).toBe(label);
      expect(key.getAttribute("title")).toBeNull();
    }
  });

  it("opens the key row from the phone keyboard button and sends Esc", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__keys")).toBeNull();

    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    const bridge = view.container.querySelector(".screen__ime-bridge");
    expect(bridge).not.toBeNull();
    expect(document.activeElement).toBe(bridge);
    expect(view.container.querySelector(".screen__foot")).toBeNull();
    const keys = view.container.querySelector(".screen__keys");
    expect(keys?.getAttribute("role")).toBe("toolbar");
    expect(keys?.getAttribute("aria-label")).toBe("Screen keys");
    expect(ariaButton(view, "Ctrl").getAttribute("aria-pressed")).toBe("false");
    expect(() => ariaButton(view, "Cmd")).toThrow();

    flush(() => current().callbacks.onCapabilities?.(capabilities("macos")));
    expect(ariaButton(view, "Cmd")).toBeTruthy();

    current().screen.send.mockClear();
    fireEvent.click(ariaButton(view, "Esc"));
    flush();
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "key", keysym: 0xff1b, pressed: true },
      { kind: "key", keysym: 0xff1b, pressed: false },
    ]);

    // A modifier toggles for one key, and a double click locks it.
    current().screen.send.mockClear();
    fireEvent.click(ariaButton(view, "Ctrl"));
    flush();
    expect(ariaButton(view, "Ctrl").getAttribute("aria-pressed")).toBe("true");
    expect(ariaButton(view, "Ctrl").className).toContain("screen__key--on");
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 0xffe3,
      pressed: true,
    });
    fireEvent.dblClick(ariaButton(view, "Ctrl"));
    flush();
    expect(ariaButton(view, "Ctrl").className).toContain("screen__key--locked");

    fireEvent.click(ariaButton(view, "Hide keyboard"));
    flush();
    expect(view.container.querySelector(".screen__keys")).toBeNull();
    expect(view.container.querySelector(".screen__foot")).not.toBeNull();
    expect(document.activeElement).not.toBe(bridge);
  });

  it("pastes the clipboard and reports a refused clipboard in the reader's language", async () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));

    stubClipboard(() => Promise.resolve("typed elsewhere"));
    fireEvent.click(ariaButton(view, "Paste to screen"));
    await waitFor(() =>
      expect(current().screen.send).toHaveBeenCalledWith({
        kind: "text",
        text: "typed elsewhere",
      }),
    );
    expect(view.container.querySelector(".screen__note--error")).toBeNull();

    flush(() => setLocale("zh-CN"));
    stubClipboard(() => Promise.reject(new Error("denied")));
    fireEvent.click(button(view, "screen__paste"));
    await waitFor(() =>
      expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
        "无法粘贴到屏幕，请重新复制文本后再试。",
      ),
    );
    // The session stays live and the screen stays controlled.
    expect(view.container.querySelector(".screen__foot")).not.toBeNull();
    expect(view.container.querySelector(".screen__overlay")).toBeNull();
  });

  it("focuses the bridge on a desktop takeover and leaves it on Ctrl+Alt+Escape", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    expect(document.activeElement).toBe(bridge);

    fireEvent.keyDown(bridge, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    expect(document.activeElement).not.toBe(bridge);
    expect(document.activeElement).toBe(button(view, "screen__close"));
    // The escape hatch belongs to the panel; the desktop never sees the key.
    expect(current().screen.send).not.toHaveBeenCalled();
  });

  it("hands the first physical key to the bridge on a touch takeover", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    expect(document.activeElement).not.toBe(bridge);
    current().screen.send.mockClear();

    // Typing in another editable field is not hijacked.
    const outside = document.createElement("input");
    document.body.append(outside);
    outside.focus();
    fireEvent.keyDown(outside, { key: "b", code: "KeyB" });
    expect(document.activeElement).toBe(outside);
    expect(current().screen.send).not.toHaveBeenCalled();
    outside.remove();

    button(view, "screen__close").focus();
    fireEvent.keyDown(document.body, { key: "a", code: "KeyA" });
    flush();
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 97,
      pressed: true,
    });
    fireEvent.keyUp(bridge, { key: "a", code: "KeyA" });
    flush();
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 97,
      pressed: false,
    });
  });

  it("still takes Ctrl+Alt+Escape as the escape hatch before the bridge has focus", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    expect(document.activeElement).not.toBe(bridge);

    const close = button(view, "screen__close");
    close.focus();
    const hotkey = new KeyboardEvent("keydown", {
      key: "Escape",
      code: "Escape",
      bubbles: true,
      cancelable: true,
      ctrlKey: true,
      altKey: true,
    });
    close.dispatchEvent(hotkey);
    flush();
    expect(hotkey.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(close);
    expect(current().screen.send).not.toHaveBeenCalled();

    // The escape is in effect: a printable key no longer hands the keyboard
    // back to the bridge.
    fireEvent.keyDown(close, { key: "a", code: "KeyA" });
    flush();
    expect(document.activeElement).toBe(close);
    expect(current().screen.send).not.toHaveBeenCalled();
  });

  it("leaves Tab, Enter, Space, and Escape to a focused panel control on touch", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    touchControlled(view);
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    const close = button(view, "screen__close");
    close.focus();
    current().screen.send.mockClear();

    for (const key of ["Tab", "Enter", " ", "Escape"]) {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      close.dispatchEvent(event);
      flush();
      expect(event.defaultPrevented, key).toBe(false);
      expect(document.activeElement, key).toBe(close);
      expect(current().screen.send, key).not.toHaveBeenCalled();
    }

    // A printable key still hands typing to the bridge.
    fireEvent.keyDown(close, { key: "a", code: "KeyA" });
    flush();
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 97,
      pressed: true,
    });

    // A modified panel key is a desktop chord, not panel navigation.
    close.focus();
    current().screen.send.mockClear();
    const chord = new KeyboardEvent("keydown", {
      key: "Tab",
      code: "Tab",
      bubbles: true,
      cancelable: true,
      ctrlKey: true,
    });
    close.dispatchEvent(chord);
    flush();
    expect(chord.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 0xff09,
      pressed: true,
    });
  });

  it("keeps the escape hatch when a mouse moves over the chrome on a mixed device", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    touchControlled(view);
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    expect(document.activeElement).toBe(bridge);
    fireEvent.keyDown(bridge, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    const close = button(view, "screen__close");
    expect(document.activeElement).toBe(close);

    // The mouse crossing the chrome switches the panel to mouse behavior; the
    // escape still holds the keyboard on the panel's own control.
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointermove", "mouse");
    flush();
    expect(document.activeElement).toBe(close);
    expect(document.activeElement).not.toBe(bridge);
  });

  it("keeps the escape hatch until the reader actively returns to the picture", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    touchControlled(view);
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    expect(document.activeElement).toBe(bridge);
    fireEvent.keyDown(bridge, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    const close = button(view, "screen__close");
    expect(document.activeElement).toBe(close);
    expect(view.container.querySelector(".screen__keys")).toBeNull();
    current().screen.send.mockClear();

    // Tab, Enter, Space, Escape, and printable keys keep the panel focus and
    // never reach the remote screen while the escape is in effect.
    for (const key of ["Tab", "Enter", " ", "Escape", "a"]) {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      close.dispatchEvent(event);
      flush();
      expect(event.defaultPrevented, key).toBe(false);
      expect(document.activeElement, key).toBe(close);
      expect(current().screen.send, key).not.toHaveBeenCalled();
    }

    // A press on the picture is an active return: the next physical key is
    // handed to the bridge again.
    const canvas = view.container.querySelector("canvas");
    if (!canvas) throw new Error("no screen canvas");
    pointerEvent(canvas, "pointerdown", "touch", 640, 400);
    pointerEvent(canvas, "pointerup", "touch", 640, 400);
    current().screen.send.mockClear();
    close.focus();
    fireEvent.keyDown(close, { key: "a", code: "KeyA" });
    flush();
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 97,
      pressed: true,
    });

    // The keyboard button and taking control are active returns too.
    fireEvent.keyDown(bridge, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    expect(document.activeElement).toBe(close);
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    expect(document.activeElement).toBe(bridge);
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
    fireEvent.click(ariaButton(view, "Hide keyboard"));
    flush();
    expect(document.activeElement).not.toBe(bridge);
    fireEvent.keyDown(document.body, { key: "Escape", ctrlKey: true, altKey: true });
    flush();
    // Releasing and retaking control clears the escape as well.
    flush(() => current().callbacks.onControl(false));
    flush(() => current().callbacks.onControl(true));
    close.focus();
    current().screen.send.mockClear();
    fireEvent.keyDown(close, { key: "b", code: "KeyB" });
    flush();
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.send).toHaveBeenCalledWith({
      kind: "key",
      keysym: 98,
      pressed: true,
    });
  });

  it("clears an input error on the next successful key but not a release error", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");

    flush(() =>
      current().callbacks.onError("the screen did not accept that text", "text_unsupported"),
    );
    expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
      "This screen does not accept typed text.",
    );
    fireEvent.keyDown(bridge, { key: "a", code: "KeyA" });
    flush();
    expect(view.container.querySelector(".screen__note--error")).toBeNull();

    // A release refusal is not an input error; typing must not hide it.
    flush(() => current().callbacks.onError("the screen could not be given back"));
    expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
      "The screen could not be shown.",
    );
    fireEvent.keyDown(bridge, { key: "b", code: "KeyB" });
    flush();
    expect(view.container.querySelector(".screen__note--error")?.textContent).toContain(
      "The screen could not be shown.",
    );
  });

  it("keeps the last pressed point visible when the soft keyboard shrinks the frame", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    sizeViewport(view, 390, 640);
    for (let step = 0; step < 3; step += 1) {
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
    }
    const stage = () => {
      const element = view.container.querySelector<HTMLElement>(".screen__stage");
      if (!element) throw new Error("no screen stage");
      return element;
    };
    const before = stage().style.transform;
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    const canvas = view.container.querySelector("canvas");
    if (!canvas) throw new Error("no screen canvas");
    Object.defineProperty(canvas, "getBoundingClientRect", {
      configurable: true,
      value: () => ({
        left: 0,
        top: 0,
        width: 1280,
        height: 800,
        right: 1280,
        bottom: 800,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      }),
    });
    // Press near the bottom of the display, then open the soft keyboard.
    pointerEvent(canvas, "pointerdown", "touch", 640, 780);
    pointerEvent(canvas, "pointerup", "touch", 640, 780);
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
    const beforeShrink = stage().style.transform;

    sizeViewport(view, 390, 300);
    flush();
    const after = stage().style.transform;
    expect(after).not.toBe(beforeShrink);
    const y = Number(after.match(/translate3d\([-\d.]+px,\s*([-\d.]+)px,\s*0(?:px)?\)/)?.[1]);
    expect(y).toBeLessThan(-400);

    // Hiding the keyboard puts the view the keyboard interrupted back.
    fireEvent.click(ariaButton(view, "Hide keyboard"));
    flush();
    sizeViewport(view, 390, 640);
    flush();
    expect(stage().style.transform).toBe(before);
  });
});

// The reader's saved login entries reach a controlled screen as entry names
// and field titles only; the Space unseals and injects the value itself.
describe("the screen's Vault blind fill", () => {
  it("offers only usable login entries behind the capability and never shows values", () => {
    const entries = [
      vaultEntry(),
      vaultEntry({
        entry: "e2",
        name: "ops-ssh",
        label: "Bastion SSH",
        template: "ssh",
        values: { host: "10.0.0.5", username: "ops", password: "ssh-secret" },
      }),
    ];
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={entries} />);
    live();
    // No capability and no control: no Vault button yet.
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, false)));
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));

    const vaultButton = button(view, "screen__vault-btn");
    expect(vaultButton.getAttribute("aria-label")).toBe("Vault");
    fireEvent.click(vaultButton);
    flush();
    const picker = view.baseElement.querySelector(".screen__vault");
    expect(picker?.getAttribute("role")).toBe("dialog");
    expect(picker?.getAttribute("aria-label")).toBe("Fill from Vault");
    const text = picker?.textContent ?? "";
    expect(text).toContain("Corp login");
    // The preview distinguishes same-named logins; secrets never appear.
    expect(text).toContain("ada · intranet.example");
    expect(text).toContain("Site");
    expect(text).toContain("Username");
    expect(text).toContain("Password");
    // The other template is not a login and offers nothing; no saved secret
    // ever reaches the panel.
    expect(text).not.toContain("Bastion SSH");
    expect(text).not.toContain("hunter2-secret");
    expect(text).not.toContain("10.0.0.5");
    expect(view.baseElement.textContent).not.toContain("hunter2-secret");

    fireEvent.click(ariaButton(view, "Fill Password from Corp login"));
    flush();
    expect(current().screen.vaultFill).toHaveBeenCalledTimes(1);
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "password");
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
  });

  it("hides the Vault button when no entry can fill a single-line field", () => {
    const custom = vaultEntry({
      template: "custom",
      schema: {
        type: "object",
        fields: [
          {
            key: "note",
            title: "Note",
            type: "string",
            format: "multiline",
          },
        ],
        required: [],
      },
    });
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[custom]} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
    view.unmount();

    const none = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    expect(none.container.querySelector(".screen__vault-btn")).toBeNull();
  });

  it("reads the user's logins when the Chat has not loaded the Vault yet", async () => {
    const commands = {
      command: vi.fn(async () => ({ entries: [vaultEntry()], requests: [] })),
    } as unknown as Commands;
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} commands={commands} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    await waitFor(() => expect(view.container.querySelector(".screen__vault-btn")).not.toBeNull());
    expect(commands.command).toHaveBeenCalledWith("vault_list", {});
    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")?.textContent).toContain("Corp login");
    expect(view.baseElement.textContent).not.toContain("hunter2-secret");
  });

  it("closes the picker on Escape or an outside press without filling", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");

    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    expect(document.activeElement?.getAttribute("aria-label")).toBe(
      "Fill Username from Corp login",
    );
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(current().screen.vaultFill).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(bridge);

    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    const outside = new Event("pointerdown", { bubbles: true, cancelable: true });
    document.body.dispatchEvent(outside);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(current().screen.vaultFill).not.toHaveBeenCalled();
    // On a desktop an outside press returns typing focus to the bridge.
    expect(document.activeElement).toBe(bridge);
  });

  it("offers the Vault key from the keyboard accessory row and returns to typing", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    const root = view.container.querySelector(".screen");
    if (!root) throw new Error("no screen panel");
    pointerEvent(root, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    const vaultKey = ariaButton(view, "Vault");
    expect(vaultKey.className).toContain("screen__vault-key");
    expect(vaultKey.getAttribute("aria-haspopup")).toBe("dialog");
    expect(vaultKey.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(vaultKey);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    expect(vaultKey.getAttribute("aria-expanded")).toBe("true");
    fireEvent.click(ariaButton(view, "Fill Username from Corp login"));
    flush();
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "username");
    expect(vaultKey.getAttribute("aria-expanded")).toBe("false");
    // The soft keyboard was open before the picker; closing returns to it.
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    expect(document.activeElement).toBe(bridge);
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
  });

  it("words the Vault errors and clears a failed fill on the next key", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    const banner = () => view.container.querySelector(".screen__note--error")?.textContent ?? "";

    flush(() => current().callbacks.onError("the Space's own words", "not_controlling"));
    expect(banner()).toContain(
      "You no longer have the screen. Take control again to keep using it.",
    );
    expect(banner()).not.toContain("the Space's own words");

    flush(() => current().callbacks.onError("the Space's own words", "vault_fill_failed"));
    expect(banner()).toContain("Could not fill that saved credential. Try again.");
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    fireEvent.keyDown(bridge, { key: "a", code: "KeyA" });
    flush();
    expect(view.container.querySelector(".screen__note--error")).toBeNull();

    flush(() => setLocale("zh-CN"));
    flush(() => current().callbacks.onError("the Space's own words", "vault_fill_failed"));
    expect(banner()).toContain("无法填入已保存的凭证，请重试。");
  });
});

// The desktop footer's zoom capsule and Keys popover.
describe("the screen's desktop controls", () => {
  it("toggles the zoom capsule between Fit and 100% (1:1)", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    sizeViewport(view, 390, 640);
    flush();
    const stage = () =>
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const capsule = () => button(view, "screen__fit");
    expect(capsule().textContent).toBe("Fit");
    expect(capsule().getAttribute("aria-label")).toBe("Show the screen at 100%");

    fireEvent.click(capsule());
    flush();
    expect(capsule().textContent).toBe("100%");
    expect(capsule().getAttribute("aria-pressed")).toBe("false");
    expect(capsule().getAttribute("aria-label")).toBe("Fit the screen to the window");
    expect(Number(stage().match(/scale\(([\d.]+)\)/)?.[1])).toBeCloseTo(1, 4);

    // A second press returns to the whole display.
    fireEvent.click(capsule());
    flush();
    expect(capsule().textContent).toBe("Fit");
    expect(capsule().getAttribute("aria-pressed")).toBe("true");
    expect(Number(stage().match(/scale\(([\d.]+)\)/)?.[1])).toBeCloseTo(390 / 1280, 4);
  });

  it("tucks the advanced keys into a desktop popover that closes without sending Escape", () => {
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
    flush(() => current().callbacks.onControl(true));
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    const toggle = button(view, "screen__keys-btn");
    expect(toggle.getAttribute("aria-label")).toBe("Keys");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(view.baseElement.querySelector(".screen__keypad")).toBeNull();

    fireEvent.click(toggle);
    flush();
    const popover = view.baseElement.querySelector(".screen__keys-pop");
    expect(popover?.getAttribute("role")).toBe("dialog");
    expect(popover?.textContent).toContain("Esc");
    expect(popover?.textContent).toContain("Tab");
    expect(popover?.textContent).toContain("Paste to screen");
    expect(popover?.textContent).not.toContain("Hide keyboard");
    expect(document.activeElement?.getAttribute("aria-label")).toBe("Esc");

    current().screen.send.mockClear();
    fireEvent.click(ariaButton(view, "Esc"));
    flush();
    expect(current().screen.send.mock.calls.map(([event]) => event)).toEqual([
      { kind: "key", keysym: 0xff1b, pressed: true },
      { kind: "key", keysym: 0xff1b, pressed: false },
    ]);
    // The popover stays open for another key, and Escape closes it without
    // reaching the desktop.
    expect(view.baseElement.querySelector(".screen__keys-pop")).not.toBeNull();
    current().screen.send.mockClear();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.baseElement.querySelector(".screen__keys-pop")).toBeNull();
    expect(current().screen.send).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(bridge);
  });

  it("shows the takeover notice for a moment and then fades it", () => {
    vi.useFakeTimers();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      flush(() => current().callbacks.onControl(true));
      expect(view.container.querySelector(".screen__control-notice")?.textContent).toBe(
        "You have the screen · Ctrl+Alt+Esc to release focus",
      );
      vi.advanceTimersByTime(2500);
      flush();
      expect(view.container.querySelector(".screen__control-notice")).toBeNull();
      view.unmount();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("the screen's local motion", () => {
  it("glides a released pan with inertia until it stops", () => {
    const frames = stubFrames();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      sizeViewport(view, 390, 640);
      flush();
      // Zoom in so the watched picture can pan.
      for (let step = 0; step < 3; step += 1) {
        fireEvent.click(ariaButton(view, "Zoom in"));
        flush();
      }
      const stage = () =>
        view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
      const before = stage();
      flush(() => inputOptions().onPanEnd?.({ x: 1, y: 0 }));
      expect(frames.pending()).toBeGreaterThan(0);
      frames.step(16);
      flush();
      expect(stage()).not.toBe(before);
      // The glide ends on its own, at the clamp or when the speed dies.
      let guard = 0;
      while (frames.pending() > 0 && guard < 200) {
        guard += 1;
        frames.step(16 * (guard + 1));
        flush();
      }
      expect(frames.pending()).toBe(0);
      // A new press cancels any glide still pending.
      flush(() => inputOptions().onPanEnd?.({ x: -2, y: 0 }));
      expect(frames.pending()).toBeGreaterThan(0);
      const root = view.container.querySelector(".screen");
      if (!root) throw new Error("no screen panel");
      pointerEvent(root, "pointerdown", "mouse");
      flush();
      expect(frames.pending()).toBe(0);
      view.unmount();
    } finally {
      frames.restore();
    }
  });

  it("auto-pans a zoomed picture while the trackpad cursor sits at the edge", () => {
    const frames = stubFrames();
    try {
      const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} />);
      live();
      flush(() => current().callbacks.onCapabilities?.(capabilities("linux")));
      sizeViewport(view, 390, 640);
      flush();
      for (let step = 0; step < 3; step += 1) {
        fireEvent.click(ariaButton(view, "Zoom in"));
        flush();
      }
      const stage = () => view.container.querySelector<HTMLElement>(".screen__stage");
      const root = view.container.querySelector(".screen");
      if (!root) throw new Error("no screen panel");
      pointerEvent(root, "pointerdown", "touch");
      flush(() => current().callbacks.onControl(true));
      fireEvent.click(ariaButton(view, "Trackpad"));
      flush();
      // An idle trackpad cursor never runs an animation frame.
      expect(frames.pending()).toBe(0);

      // A finger moving the cursor into the right edge band starts the follow
      // loop; lifting the finger or leaving the band stops it at once.
      flush(() => inputOptions().onCursor?.({ x: 1279, y: 400 }));
      expect(frames.pending()).toBe(0);
      flush(() => inputOptions().onCursorMotion?.(true));
      expect(frames.pending()).toBeGreaterThan(0);
      const before = stage()?.style.transform ?? "";
      frames.step(16);
      flush();
      const after = stage()?.style.transform ?? "";
      expect(after).not.toBe(before);

      // A centre cursor pushes no edge, so the follow loop stops holding still.
      flush(() => inputOptions().onCursor?.({ x: 640, y: 400 }));
      frames.step(32);
      flush();
      expect(frames.pending()).toBe(0);
      const centred = stage()?.style.transform ?? "";
      frames.step(48);
      flush();
      expect(stage()?.style.transform).toBe(centred);

      // Lifting the finger ends the gesture even while the cursor stays at the
      // edge: the loop never keeps running from its position alone.
      flush(() => inputOptions().onCursor?.({ x: 1279, y: 400 }));
      expect(frames.pending()).toBeGreaterThan(0);
      flush(() => inputOptions().onCursorMotion?.(false));
      expect(frames.pending()).toBe(0);

      // Leaving trackpad stops the loop and clears the cursor.
      fireEvent.click(ariaButton(view, "Direct touch"));
      flush();
      expect(frames.pending()).toBe(0);
      expect(view.container.querySelector(".screen__cursor")).toBeNull();
      view.unmount();
    } finally {
      frames.restore();
    }
  });
});

// Watching the Bot's screen: the action it is doing and the point it names,
// kept apart from the reader's own touch feedback and hidden under control.

describe("the screen's Vault picker lifecycle", () => {
  it("freezes the zoomed view and returns typing focus after a picked click", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    sizeViewport(view, 390, 640);
    flush();
    // Zoom while watching, then take the screen on a phone.
    for (let step = 0; step < 6; step += 1) {
      fireEvent.click(ariaButton(view, "Zoom in"));
      flush();
    }
    const fitted = view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform;
    touchControlled(view);
    const canvas = view.container.querySelector("canvas");
    if (!canvas) throw new Error("no screen canvas");
    Object.defineProperty(canvas, "getBoundingClientRect", {
      configurable: true,
      value: () => ({
        left: 0,
        top: 0,
        width: 1280,
        height: 800,
        right: 1280,
        bottom: 800,
        x: 0,
        y: 0,
        toJSON: () => ({}),
      }),
    });
    pointerEvent(canvas, "pointerdown", "touch", 640, 400);
    pointerEvent(canvas, "pointerup", "touch", 640, 400);
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    sizeViewport(view, 390, 300);
    flush();
    const stage = () =>
      view.container.querySelector<HTMLElement>(".screen__stage")?.style.transform ?? "";
    const revealed = stage();
    expect(revealed).not.toBe(fitted);

    // Opening the picker blurs the bridge in the browser; the keyboard state
    // and the revealed view stay frozen while the picker is open.
    fireEvent.click(ariaButton(view, "Vault"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
    expect(stage()).toBe(revealed);

    // Picking a field restores typing focus and keeps the keyboard row open.
    fireEvent.click(ariaButton(view, "Fill Username from Corp login"));
    flush();
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    expect(document.activeElement).toBe(bridge);
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "username");

    // Hiding the keyboard puts the pre-keyboard fit back.
    fireEvent.click(ariaButton(view, "Hide keyboard"));
    flush();
    sizeViewport(view, 390, 640);
    flush();
    expect(stage()).toBe(fitted);
  });

  it("does not return typing focus on a phone when the picker is dismissed by an outside press", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    sizeViewport(view, 390, 640);
    touchControlled(view);
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    fireEvent.click(ariaButton(view, "Vault"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();

    const outside = new Event("pointerdown", { bubbles: true, cancelable: true });
    document.body.dispatchEvent(outside);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    const bridge = view.container.querySelector(".screen__ime-bridge");
    expect(document.activeElement).not.toBe(bridge);
    expect(view.container.querySelector(".screen__keys")).toBeNull();
  });

  it("keeps the desktop keyboard state closed after any Vault dismissal", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    const root = view.container.querySelector(".screen");
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!root || !bridge) throw new Error("the panel is missing its root or bridge");
    const showsKeysWhenTouch = () => {
      pointerEvent(root, "pointerdown", "touch");
      flush();
      const shown = view.container.querySelector(".screen__keys") !== null;
      pointerEvent(root, "pointerdown", "mouse");
      flush();
      return shown;
    };
    const openVault = () => {
      fireEvent.click(button(view, "screen__vault-btn"));
      flush();
      expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    };

    // Escape.
    openVault();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(document.activeElement).toBe(bridge);
    expect(showsKeysWhenTouch()).toBe(false);

    // An outside press.
    openVault();
    document.body.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(document.activeElement).toBe(bridge);
    expect(showsKeysWhenTouch()).toBe(false);

    // Picking a field.
    openVault();
    fireEvent.click(ariaButton(view, "Fill Username from Corp login"));
    flush();
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "username");
    expect(document.activeElement).toBe(bridge);
    expect(showsKeysWhenTouch()).toBe(false);
  });

  it("keeps the phone keyboard closed when the Vault opened without it", async () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    touchControlled(view);
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");
    const footerVault = () => button(view, "screen__vault-btn");
    const keyboardShown = () => view.container.querySelector(".screen__keys") !== null;
    const expectClosedWithStableFocus = async () => {
      expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
      expect(keyboardShown()).toBe(false);
      expect(document.activeElement).not.toBe(bridge);
      await waitFor(() => expect(document.activeElement).toBe(footerVault()));
    };

    // Escape.
    fireEvent.click(footerVault());
    flush();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    await expectClosedWithStableFocus();

    // The trigger toggles the picker closed.
    fireEvent.click(footerVault());
    flush();
    fireEvent.click(footerVault());
    flush();
    await expectClosedWithStableFocus();

    // Picking a field and an outside press leave the keyboard closed too.
    fireEvent.click(footerVault());
    flush();
    fireEvent.click(ariaButton(view, "Fill Username from Corp login"));
    flush();
    expect(current().screen.vaultFill).toHaveBeenCalledWith("corp-login", "username");
    await expectClosedWithStableFocus();

    fireEvent.click(footerVault());
    flush();
    document.body.dispatchEvent(new Event("pointerdown", { bubbles: true, cancelable: true }));
    flush();
    await expectClosedWithStableFocus();
  });

  it("closes an open phone key row and avoids document.body when Vault closes", async () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    touchControlled(view);
    const bridge = view.container.querySelector<HTMLTextAreaElement>(".screen__ime-bridge");
    if (!bridge) throw new Error("no input bridge in the panel");

    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    const keyRowKey = ariaButton(view, "Vault");
    expect(keyRowKey.className).toContain("screen__vault-key");
    fireEvent.click(keyRowKey);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(keyRowKey.isConnected).toBe(false);
    expect(view.container.querySelector(".screen__keys")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(button(view, "screen__vault-btn")));
    expect(document.activeElement).not.toBe(keyRowKey);

    // Picking a field with the keyboard open restores typing and the key row.
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    fireEvent.click(ariaButton(view, "Vault"));
    flush();
    const pickerKey = ariaButton(view, "Vault");
    fireEvent.click(ariaButton(view, "Fill Username from Corp login"));
    flush();
    expect(view.container.querySelector(".screen__keys")).not.toBeNull();
    expect(document.activeElement).toBe(bridge);
    expect(current().screen.vaultFill).toHaveBeenLastCalledWith("corp-login", "username");
    expect(pickerKey.getAttribute("aria-expanded")).toBe("false");
  });

  it("falls back to a surviving room control when the Vault trigger disappears", async () => {
    const [entries, setEntries] = createSignal<VaultEntry[] | undefined>([vaultEntry()]);
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} immersive vaultEntries={entries()} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    touchControlled(view);
    const back = ariaButton(view, "Back to the Chat");

    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    setEntries([]);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
    expect(view.container.querySelector(".screen__keys")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(back));

    // With the keyboard open, an outside state change closes both the picker
    // and the key row and still lands on the room's own back button.
    setEntries([vaultEntry()]);
    flush();
    fireEvent.click(ariaButton(view, "Show keyboard"));
    flush();
    fireEvent.click(ariaButton(view, "Vault"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
    setEntries([]);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(view.container.querySelector(".screen__keys")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(back));
    expect(document.activeElement).not.toBe(document.body);
  });

  it("filters long login lists and replaces its own fetch with the parent's list", async () => {
    const entries = Array.from({ length: 7 }, (_, index) =>
      vaultEntry({
        entry: `e${index}`,
        name: `login-${index}`,
        label: `Shared login ${index}`,
        values: {
          url: `https://${index}.example`,
          username: `user${index}`,
          password: `secret-${index}`,
        },
      }),
    );
    const [parent, setParent] = createSignal<VaultEntry[] | undefined>(entries);
    const view = render(() => <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={parent()} />);
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    const picker = () => view.baseElement.querySelector(".screen__vault");
    expect(picker()?.textContent).toContain("user0 · 0.example");
    const filter = picker()?.querySelector<HTMLInputElement>(
      ".screen__vault-filter .search-input__field",
    );
    if (!filter) throw new Error("a long login list has no filter");
    fireEvent.input(filter, { target: { value: "user6" } });
    flush();
    expect(picker()?.textContent).toContain("user6 · 6.example");
    expect(picker()?.textContent).not.toContain("user0 · 0.example");
    expect(picker()?.querySelectorAll(".screen__vault-field").length).toBe(3);
    fireEvent.input(filter, { target: { value: "nothing-matches" } });
    flush();
    expect(picker()?.querySelector(".screen__vault-empty")?.textContent).toBe(
      "No saved entry matches.",
    );

    // The parent's loaded list replaces the panel's own entries.
    setParent([
      vaultEntry({
        entry: "parent",
        name: "parent-login",
        label: "Parent login",
        values: { url: "https://parent.example", username: "parent-user", password: "pw" },
      }),
    ]);
    flush();
    fireEvent.input(filter, { target: { value: "" } });
    flush();
    expect(picker()?.textContent).toContain("Parent login");
    expect(picker()?.textContent).not.toContain("Shared login 0");

    // Deleting the last parent entry removes the button and closes the picker
    // instead of resurrecting the panel's earlier fetch.
    setParent([]);
    flush();
    expect(picker()).toBeNull();
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
  });

  it("uses the parent list instead of keeping its own fetched entries", async () => {
    const fetched = vaultEntry({ entry: "fetched", name: "fetched-login", label: "Fetched login" });
    const commands = {
      command: vi.fn(async () => ({ entries: [fetched], requests: [] })),
    } as unknown as Commands;
    const [parent, setParent] = createSignal<VaultEntry[] | undefined>(undefined);
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} vaultEntries={parent()} commands={commands} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    flush(() => current().callbacks.onControl(true));
    await waitFor(() => expect(view.container.querySelector(".screen__vault-btn")).not.toBeNull());
    fireEvent.click(button(view, "screen__vault-btn"));
    flush();
    expect(view.baseElement.querySelector(".screen__vault")?.textContent).toContain(
      "Fetched login",
    );

    setParent([
      vaultEntry({
        entry: "parent",
        name: "parent-login",
        label: "Parent login",
        values: { url: "https://parent.example", username: "parent-user", password: "pw" },
      }),
    ]);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")?.textContent).toContain("Parent login");
    expect(view.baseElement.querySelector(".screen__vault")?.textContent).not.toContain(
      "Fetched login",
    );

    setParent([]);
    flush();
    expect(view.baseElement.querySelector(".screen__vault")).toBeNull();
    expect(view.container.querySelector(".screen__vault-btn")).toBeNull();
  });

  it("keeps Tab inside the Vault picker while a phone room holds focus", () => {
    const view = render(() => (
      <ScreenPanel bot="b1" onClose={() => {}} immersive vaultEntries={[vaultEntry()]} />
    ));
    live();
    flush(() => current().callbacks.onCapabilities?.(capabilities("linux", true, true)));
    pointerEvent(view.container.querySelector(".screen") as Element, "pointerdown", "touch");
    flush(() => current().callbacks.onControl(true));
    fireEvent.click(ariaButton(view, "Vault"));
    flush();
    const first = ariaButton(view, "Fill Username from Corp login");
    const last = ariaButton(view, "Fill Site from Corp login");
    expect(document.activeElement).toBe(first);
    last.focus();
    fireEvent.keyDown(last, { key: "Tab" });
    flush();
    expect(document.activeElement).toBe(first);
    expect(view.baseElement.querySelector(".screen__vault")).not.toBeNull();
  });
});

// The workbench entry names itself, counts running processes, and returns
// focus deliberately when its selected tab empties.
