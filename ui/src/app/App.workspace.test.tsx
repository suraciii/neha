import { cleanup, fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { space } from "@/test/fakeSpace";
import { element, openChat, rosterRow, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

afterEach(() => cleanup());

describe("the Chat workspace layout", () => {
  useView();

  it("opens a Chat-only detail drawer while keeping the roster usable", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();
    const chat = element<HTMLElement>(view, ".chat-pane");
    flush(() => fireEvent.click(element(view, ".chat__name")));

    expect(element(view, ".main").className).toContain("main--detail-overlay");
    await waitFor(() => expect(element(view, ".computer")).toBeTruthy());
    expect(chat.isConnected).toBe(true);
    expect(chat.hasAttribute("inert")).toBe(true);
    expect(element(view, ".chat-shell-scrim")).toBeTruthy();
    expect(element(view, ".roster").hasAttribute("inert")).toBe(false);

    // The drawer closes from the uncovered Chat; focus returns to the title.
    flush(() => fireEvent.click(element(view, ".chat-shell-scrim")));
    expect(view.baseElement.querySelector(".computer")).toBeNull();
    expect(chat.hasAttribute("inert")).toBe(false);
    expect(element(view, ".main").className).not.toContain("main--detail-overlay");
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".chat__name")));

    // Choosing another Bot directly is one navigation, not a click on the scrim.
    flush(() => fireEvent.click(element(view, ".chat__name")));
    expect(element(view, ".computer")).toBeTruthy();
    flush(() => fireEvent.click(rosterRow(view, space.otherBot.name)));
    await waitFor(() =>
      expect(element(view, ".chat__name-text").textContent).toBe(space.otherBot.name),
    );
    expect(view.baseElement.querySelector(".computer")).toBeNull();
    expect(element(view, ".chat-pane:not(.chat-pane--retiring)").hasAttribute("inert")).toBe(false);
  });

  it("folds the roster with the keyboard while keeping its entries reachable", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await openChat();
    const separator = element<HTMLElement>(view, ".pane-resizer--roster");
    flush(() => fireEvent.keyDown(separator, { key: "Home" }));

    expect(element(view, ".roster").className).toContain("roster--collapsed");
    expect(element<HTMLElement>(view, ".app").style.getPropertyValue("--roster-width")).toBe(
      "88px",
    );
    expect(separator.getAttribute("aria-valuenow")).toBe("88");
    expect(separator.getAttribute("aria-valuemin")).toBe("88");
    expect(rosterRow(view, space.otherBot.name)).toBeTruthy();
    const botRow = rosterRow(view, space.bot.name);
    expect(botRow.getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      fireEvent.mouseEnter(botRow);
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toContain(space.bot.name);
      fireEvent.mouseLeave(botRow);
      flush();
    } finally {
      vi.useRealTimers();
    }

    flush(() => fireEvent.click(rosterRow(view, space.otherBot.name)));
    await waitFor(() =>
      expect(element(view, ".chat__name-text").textContent).toBe(space.otherBot.name),
    );

    flush(() => fireEvent.keyDown(separator, { key: "Enter" }));
    expect(element(view, ".roster").className).not.toContain("roster--collapsed");
    expect(rosterRow(view, space.bot.name).getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      fireEvent.mouseEnter(rosterRow(view, space.bot.name));
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')).toBeNull();
      fireEvent.mouseLeave(rosterRow(view, space.bot.name));
      flush();
    } finally {
      vi.useRealTimers();
    }
    expect(element<HTMLElement>(view, ".app").style.getPropertyValue("--roster-width")).toBe(
      "288px",
    );
  });

  it("keeps Primary identity accessible without a visible star or header gear", async () => {
    const view = await openChat();
    const primary = rosterRow(view, space.bot.name);
    expect(primary.querySelector("[data-primary-bot]")?.textContent).toContain("Primary");
    expect(primary.querySelector(".roster__primary-mark")).toBeNull();
    expect(view.baseElement.querySelector(".chat__bot-settings")).toBeNull();
  });
});
