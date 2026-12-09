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
});
