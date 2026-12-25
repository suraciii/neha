// The Space rows both trusted pages draw: the quiet marker that names the
// Spaces this computer serves, and the offline hint beside it.
import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SpaceEntry } from "@/shared/desktop";
import { setLocale, t } from "@/shared/i18n";
import SpaceList from "./SpaceList";

const local: SpaceEntry = {
  key: "local",
  label: "This computer",
  host: "localhost",
  kind: "local",
  active: false,
  waiting: 0,
  online: true,
  thisComputer: true,
  computerOnline: true,
};

const acme: SpaceEntry = {
  key: "https://acme.example",
  label: "Acme",
  host: "acme.example",
  kind: "remote",
  active: false,
  waiting: 0,
  online: true,
  thisComputer: true,
  computerOnline: true,
};

const studio: SpaceEntry = {
  ...acme,
  key: "https://studio.example",
  label: "Studio",
  host: "studio.example",
  computerOnline: false,
};

// A Space the User opened by address but never added this computer to.
const old: SpaceEntry = {
  key: "https://old.example",
  label: "Old Space",
  host: "old.example",
  kind: "remote",
  active: false,
  waiting: 0,
  online: true,
};

function rows(view: ReturnType<typeof render>): HTMLButtonElement[] {
  return Array.from(view.container.querySelectorAll<HTMLButtonElement>(".spacelist__open"));
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("the Space list", () => {
  it("marks the Spaces this computer serves and their Local Computer state", () => {
    const view = render(() => <SpaceList spaces={[local, acme, studio, old]} onOpen={() => {}} />);
    const [localRow, acmeRow, studioRow, oldRow] = rows(view);

    // The Local Space already says "This computer" as its name, so its marker
    // stays a dot and keeps the words for assistive tech instead of repeating
    // them on the row.
    const localMarker = localRow?.querySelector(".spacelist__computer");
    expect(localMarker?.querySelector(".spacelist__computer-label")).toBeNull();
    expect(localMarker?.querySelector(".sr-only")?.textContent).toBe(
      t("settings.computers.thisComputer"),
    );
    expect(localMarker?.getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      fireEvent.mouseEnter(localMarker as HTMLElement);
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(
        t("settings.computers.thisComputer"),
      );
      fireEvent.mouseLeave(localMarker as HTMLElement);
      flush();
    } finally {
      vi.useRealTimers();
    }
    expect(localMarker?.classList.contains("is-offline")).toBe(false);

    // A remote Space this machine was added to says so beside its host.
    const acmeMarker = acmeRow?.querySelector(".spacelist__computer");
    expect(acmeMarker?.querySelector(".spacelist__computer-label")?.textContent).toBe(
      t("settings.computers.thisComputer"),
    );
    expect(acmeMarker?.classList.contains("is-offline")).toBe(false);

    // The same Space whose Local Computer is offline says that instead.
    const studioMarker = studioRow?.querySelector(".spacelist__computer");
    expect(studioMarker?.querySelector(".spacelist__computer-label")?.textContent).toBe(
      `${t("settings.computers.thisComputer")} · ${t("spaces.offline")}`,
    );
    expect(studioMarker?.classList.contains("is-offline")).toBe(true);
    expect(studioMarker?.getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      fireEvent.mouseEnter(studioMarker as HTMLElement);
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(
        `${t("settings.computers.thisComputer")} · ${t("spaces.offline")}`,
      );
      fireEvent.mouseLeave(studioMarker as HTMLElement);
      flush();
    } finally {
      vi.useRealTimers();
    }

    // A Space that lives elsewhere, or an older shell that sends no computer
    // fields, carries no marker.
    expect(oldRow?.querySelector(".spacelist__computer")).toBeNull();
  });

  it("says Offline once when both the Space and its computer are offline", () => {
    const localOffline: SpaceEntry = { ...local, computerOnline: false };
    const remoteOffline: SpaceEntry = { ...acme, online: false, computerOnline: false };
    const view = render(() => (
      <SpaceList spaces={[localOffline, remoteOffline]} onOpen={() => {}} />
    ));
    const [localRow, remoteRow] = rows(view);

    const localMarker = localRow?.querySelector(".spacelist__computer");
    expect(localMarker?.classList.contains("is-offline")).toBe(true);
    expect(localMarker?.querySelector(".spacelist__computer-offline")?.textContent).toBe(
      t("spaces.offline"),
    );
    expect(localMarker?.getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      fireEvent.mouseEnter(localMarker as HTMLElement);
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(
        `${t("settings.computers.thisComputer")} · ${t("spaces.offline")}`,
      );
      fireEvent.mouseLeave(localMarker as HTMLElement);
      flush();
    } finally {
      vi.useRealTimers();
    }

    // The row's own Offline already names the Space's state; the marker keeps
    // its quiet dot and the relationship without a second Offline word.
    const remoteMarker = remoteRow?.querySelector(".spacelist__computer");
    expect(remoteMarker?.classList.contains("is-offline")).toBe(true);
    expect(remoteMarker?.querySelector(".spacelist__computer-label")?.textContent).toBe(
      t("settings.computers.thisComputer"),
    );
    expect(remoteRow?.querySelector(".spacelist__offline")?.textContent).toBe(t("spaces.offline"));
  });
});
