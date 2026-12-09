import { afterEach, describe, expect, it } from "vitest";
import { holdFocusIn } from "./focusTrap";

afterEach(() => {
  document.body.innerHTML = "";
});

describe("holdFocusIn", () => {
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

  it("leaves a nested dialog's keyboard to that dialog", () => {
    // Settings opens one Model's configuration; the configuration dialog holds
    // the keyboard while it is open, so the surface underneath must not pull
    // the focus back (that fight recursed until the stack overflowed).
    document.body.innerHTML = `
      <div class="dialog" id="surface"><button id="surface-first">First</button></div>
      <div class="dialog" id="nested"><button id="nested-first">Nested</button></div>`;
    const surface = document.getElementById("surface") as HTMLElement;
    const first = document.getElementById("surface-first") as HTMLButtonElement;
    const nestedFirst = document.getElementById("nested-first") as HTMLButtonElement;
    const release = holdFocusIn({ panel: () => surface, fallback: () => first });
    try {
      nestedFirst.focus();
      expect(document.activeElement).toBe(nestedFirst);
    } finally {
      release();
    }
  });
});
