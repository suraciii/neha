import { afterEach, describe, expect, it } from "vitest";
import { firstFocusable, holdFocusIn, keyboardHolder, moveFocusFrom } from "./focusTrap";

afterEach(() => {
  document.body.innerHTML = "";
});

function tab(shiftKey = false) {
  const event = new KeyboardEvent("keydown", { key: "Tab", shiftKey, cancelable: true });
  document.dispatchEvent(event);
  expect(event.defaultPrevented).toBe(true);
  return document.activeElement?.id;
}

describe("holdFocusIn", () => {
  it("wraps both ways through the current choice of the last radio group", () => {
    document.body.innerHTML = `
      <button id="close">Close</button>
      <input type="radio" name="mode" id="standard" checked>
      <input type="radio" name="mode" id="auto">`;
    const release = holdFocusIn({ panel: () => document.body, fallback: () => undefined });
    try {
      document.getElementById("standard")?.focus();
      expect(tab()).toBe("close");
      expect(tab(true)).toBe("standard");
      document.getElementById("auto")?.click();
      document.getElementById("close")?.focus();
      expect(tab(true)).toBe("auto");
    } finally {
      release();
    }
  });

  it("keeps same-name groups in separate forms and skips unavailable controls", () => {
    document.body.innerHTML = `
      <form><input type="radio" name="mode"><input type="radio" name="mode" id="chosen" checked></form>
      <form>
        <input type="radio" name="mode" checked disabled>
        <input type="radio" name="mode" id="start">
        <input type="radio" name="mode" id="end">
        <input type="radio" name="mode" tabindex="-1">
        <div hidden><button>Hidden</button></div>
        <input type="hidden">
      </form>`;
    const release = holdFocusIn({ panel: () => document.body, fallback: () => undefined });
    try {
      const first = firstFocusable(document.body);
      expect(first?.id).toBe("chosen");
      first?.focus();
      expect(tab(true)).toBe("end");
      document.getElementById("start")?.focus();
      expect(tab()).toBe("chosen");
    } finally {
      release();
    }
  });

  it("takes a stray focus back to the surface's own fallback", () => {
    document.body.innerHTML = `
      <div class="dialog" id="surface"><button id="surface-first">First</button></div>
      <button id="outside">Outside</button>`;
    const surface = document.getElementById("surface") as HTMLElement;
    const first = document.getElementById("surface-first") as HTMLButtonElement;
    const outside = document.getElementById("outside") as HTMLButtonElement;
    const release = holdFocusIn({ panel: () => surface, fallback: () => first });
    try {
      outside.focus();
      expect(document.activeElement).toBe(first);
    } finally {
      release();
    }
  });

  it("gives the keyboard to the dialog that opened last", () => {
    // Settings opens one Model's configuration. The dialog above holds the
    // keyboard: focusing the surface underneath comes back to it, while a
    // focus outside every dialog lands nowhere it does not own.
    document.body.innerHTML = `
      <div class="dialog" id="surface"><button id="surface-first">First</button></div>
      <div class="dialog" id="nested"><button id="nested-first">Nested</button></div>`;
    const surface = document.getElementById("surface") as HTMLElement;
    const nested = document.getElementById("nested") as HTMLElement;
    const first = document.getElementById("surface-first") as HTMLButtonElement;
    const nestedFirst = document.getElementById("nested-first") as HTMLButtonElement;
    const releaseSurface = holdFocusIn({ panel: () => surface, fallback: () => first });
    const releaseNested = holdFocusIn({ panel: () => nested, fallback: () => nestedFirst });
    try {
      first.focus();
      expect(document.activeElement).toBe(nestedFirst);
      nestedFirst.focus();
      expect(document.activeElement).toBe(nestedFirst);
    } finally {
      releaseNested();
      releaseSurface();
    }
  });

  it("keeps a details disclosure inside the surface's Tab order", () => {
    document.body.innerHTML = `
      <div id="surface">
        <button id="first">Install</button>
        <details><summary id="details">Technical details</summary><p>Source and digest</p></details>
      </div>`;
    const release = holdFocusIn({
      panel: () => document.getElementById("surface") ?? undefined,
      fallback: () => undefined,
    });
    try {
      document.getElementById("details")?.focus();
      expect(tab()).toBe("first");
      document.getElementById("first")?.focus();
      expect(tab(true)).toBe("details");
    } finally {
      release();
    }
  });

  it("keeps a default-focusable iframe in the surface's Tab order", () => {
    document.body.innerHTML = `
      <div id="surface">
        <button id="first">Close</button>
        <iframe id="frame" title="Interactive view"></iframe>
      </div>`;
    const surface = document.getElementById("surface") as HTMLElement;
    const first = document.getElementById("first") as HTMLButtonElement;
    const frame = document.getElementById("frame") as HTMLIFrameElement;
    const release = holdFocusIn({ panel: () => surface, fallback: () => first });
    try {
      first.focus();
      // Forward Tab from the button reaches the iframe instead of wrapping.
      const forward = new KeyboardEvent("keydown", { key: "Tab", cancelable: true });
      document.dispatchEvent(forward);
      expect(forward.defaultPrevented).toBe(false);
      // Backward Tab from the first stop wraps to the iframe.
      const backward = new KeyboardEvent("keydown", {
        key: "Tab",
        shiftKey: true,
        cancelable: true,
      });
      document.dispatchEvent(backward);
      expect(backward.defaultPrevented).toBe(true);
      expect(document.activeElement).toBe(frame);
      // Forward Tab from the last stop wraps back to the first button.
      const wrap = new KeyboardEvent("keydown", { key: "Tab", cancelable: true });
      document.dispatchEvent(wrap);
      expect(wrap.defaultPrevented).toBe(true);
      expect(document.activeElement).toBe(first);
    } finally {
      release();
    }
  });

  it("resumes the surface underneath when the dialog above closes", () => {
    document.body.innerHTML = `
      <div class="dialog" id="surface"><button id="surface-first">First</button></div>
      <div class="dialog" id="nested"><button id="nested-first">Nested</button></div>
      <button id="outside">Outside</button>`;
    const surface = document.getElementById("surface") as HTMLElement;
    const nested = document.getElementById("nested") as HTMLElement;
    const first = document.getElementById("surface-first") as HTMLButtonElement;
    const nestedFirst = document.getElementById("nested-first") as HTMLButtonElement;
    const outside = document.getElementById("outside") as HTMLButtonElement;
    const releaseSurface = holdFocusIn({ panel: () => surface, fallback: () => first });
    const releaseNested = holdFocusIn({ panel: () => nested, fallback: () => nestedFirst });
    try {
      releaseNested();
      outside.focus();
      expect(document.activeElement).toBe(first);
    } finally {
      releaseSurface();
    }
  });

  it("names the surface that holds the keyboard", () => {
    // No surface open: nothing holds the keyboard.
    expect(keyboardHolder()).toBeUndefined();

    const surface = (id: string): HTMLDivElement => {
      const element = document.createElement("div");
      element.id = id;
      document.body.append(element);
      return element;
    };
    const lower = surface("lower");
    const upper = surface("upper");
    const releaseLower = holdFocusIn({ panel: () => lower, fallback: () => lower });
    expect(keyboardHolder()).toBe(lower);
    const releaseUpper = holdFocusIn({ panel: () => upper, fallback: () => upper });
    // The surface opened last holds it.
    expect(keyboardHolder()).toBe(upper);
    releaseUpper();
    expect(keyboardHolder()).toBe(lower);

    // A surface whose panel left the document no longer holds the keyboard.
    lower.remove();
    expect(keyboardHolder()).toBeUndefined();
    releaseLower();
  });
});

describe("moveFocusFrom", () => {
  it("walks forward and backward from the control that was focused", () => {
    document.body.innerHTML = `
      <button id="before">Before</button>
      <button id="trigger">Trigger</button>
      <button id="after">After</button>`;
    const trigger = document.getElementById("trigger") as HTMLButtonElement;

    moveFocusFrom(trigger);
    expect(document.activeElement?.id).toBe("after");
    moveFocusFrom(trigger, true);
    expect(document.activeElement?.id).toBe("before");
  });

  it("enters a radio group where the browser would, not at its first input", () => {
    document.body.innerHTML = `
      <button id="trigger">Trigger</button>
      <input type="radio" name="mode" id="first">
      <input type="radio" name="mode" id="chosen" checked>
      <button id="after">After</button>`;
    const trigger = document.getElementById("trigger") as HTMLButtonElement;

    moveFocusFrom(trigger);
    expect(document.activeElement?.id).toBe("chosen");
  });
});
