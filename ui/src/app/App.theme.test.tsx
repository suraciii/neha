// The Preferences section of the Settings dialog: the three theme choices in the
// User's words, the choice applied at once, and System following the device.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import {
  element,
  openSettingsSurface,
  panelText,
  renderApp,
  setSystemTheme,
  settingsSection,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

function choices(view: View): HTMLButtonElement[] {
  return Array.from(
    view.baseElement.querySelectorAll<HTMLButtonElement>('fieldset[aria-label="Theme"] button'),
  );
}

async function openPreferences(): Promise<View> {
  const view = renderApp();
  await waitFor(() => expect(element(view, ".roster__account")).toBeTruthy());
  await openSettingsSurface(view);
  flush(() => fireEvent.click(settingsSection(view, "Preferences")));
  await waitFor(() => expect(choices(view)).toHaveLength(3));
  return view;
}

describe("the Preferences section", () => {
  useView();

  it("offers System, Light, and Dark and applies the chosen theme at once", async () => {
    const view = await openPreferences();
    // The section names the choices in the User's words and starts on System.
    expect(panelText(view, "Preferences")).toContain("System");
    expect(panelText(view, "Preferences")).toContain("Light");
    expect(panelText(view, "Preferences")).toContain("Dark");
    expect(choices(view).map((item) => item.textContent?.trim())).toEqual([
      "System",
      "Light",
      "Dark",
    ]);
    expect(choices(view)[0]?.getAttribute("aria-pressed")).toBe("true");
    expect(document.documentElement.dataset.theme).toBe("light");

    // Dark applies to the whole client at once and is kept for the next open.
    flush(() => fireEvent.click(choices(view)[2] as HTMLButtonElement));
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(localStorage.getItem("neha.theme")).toBe("dark");
    expect(choices(view)[2]?.getAttribute("aria-pressed")).toBe("true");

    // Light pins the other way.
    flush(() => fireEvent.click(choices(view)[1] as HTMLButtonElement));
    expect(document.documentElement.dataset.theme).toBe("light");
    expect(localStorage.getItem("neha.theme")).toBe("light");
  });

  it("follows the device while System is chosen and holds a pinned choice", async () => {
    const view = await openPreferences();

    // System follows the device while the dialog is open.
    flush(() => setSystemTheme("dark"));
    expect(document.documentElement.dataset.theme).toBe("dark");
    flush(() => setSystemTheme("light"));
    expect(document.documentElement.dataset.theme).toBe("light");

    // A pinned Light ignores the device.
    flush(() => fireEvent.click(choices(view)[1] as HTMLButtonElement));
    flush(() => setSystemTheme("dark"));
    expect(document.documentElement.dataset.theme).toBe("light");

    // Choosing System again takes the device's current preference at once.
    flush(() => fireEvent.click(choices(view)[0] as HTMLButtonElement));
    expect(document.documentElement.dataset.theme).toBe("dark");
    expect(choices(view)[0]?.getAttribute("aria-pressed")).toBe("true");
  });
});
