import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Commands } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { botUsageOf, fileOf } from "@/test/fakeSpace";
import type { BotPanelEntry, BotPanelIntent } from "../model/panels";
import ChatSidebar, { type SidebarTab } from "./ChatSidebar";

const bot: Bot = {
  id: "b1",
  owner: "u1",
  name: "Scout",
  computer: "p1",
  chat: "h1",
  created: "2026-01-01T00:00:00.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: botUsageOf(),
  skills: [],
  mcps: [],
};

const account = { id: "u1", display_name: "Ada" } as Account;

function commands(files: ReturnType<typeof fileOf>[] = []): Commands {
  return {
    command: vi.fn(async () => ({ bot: "b1", pages: [], files })),
  } as unknown as Commands;
}

function view(
  options: {
    tab?: SidebarTab;
    onTab?: (tab: SidebarTab) => void;
    onBot?: (entry: BotPanelEntry, intent?: BotPanelIntent) => void;
    onClose?: () => void;
    shownCommands?: Commands;
    soloLocal?: boolean;
    fullPage?: boolean;
    shownBot?: Bot;
  } = {},
) {
  const onTab = options.onTab ?? vi.fn();
  const onBot = options.onBot ?? vi.fn();
  const onClose = options.onClose ?? vi.fn();
  const rendered = render(() => (
    <ChatSidebar
      bot={options.shownBot ?? bot}
      soloLocal={options.soloLocal}
      account={account}
      users={[]}
      commands={options.shownCommands ?? commands()}
      pageEvents={0}
      fileEvents={0}
      tab={options.tab ?? "activity"}
      onTab={onTab}
      onBot={onBot}
      onClose={onClose}
      fullPage={options.fullPage}
    >
      <div data-testid="activity-body">work</div>
    </ChatSidebar>
  ));
  return { ...rendered, onTab, onBot, onClose };
}

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector}`);
  return found;
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("ChatSidebar", () => {
  it("opens Bot settings from the icon control and closes the overview", () => {
    const { container, onBot, onClose } = view();
    expect(container.querySelector("#bot-overview")).toBe(container.querySelector(".computer"));
    const settings = element<HTMLButtonElement>(container, ".computer__settings");
    expect(settings.classList.contains("icon-btn")).toBe(true);
    expect(settings.getAttribute("aria-label")).toBe("Bot settings");
    expect(settings.textContent?.trim()).toBe("");
    expect(settings.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-gear");
    fireEvent.click(settings);
    expect(onBot).toHaveBeenCalledWith("info");

    fireEvent.click(element<HTMLButtonElement>(container, ".computer__close"));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("uses Back on the left and the settings icon on the right in full-page details", () => {
    const { container, onBot, onClose } = view({ fullPage: true });
    expect(container.querySelector(".computer__close")).toBeNull();
    expect(container.querySelector(".computer__back use")?.getAttribute("href")).toBe(
      "/sprite.svg#i-chevron-left",
    );
    const settings = element<HTMLButtonElement>(container, ".computer__settings");
    expect(settings.classList.contains("icon-btn")).toBe(true);
    expect(settings.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-gear");
    expect(settings.getAttribute("aria-label")).toBe("Bot settings");
    expect(settings.textContent?.trim()).toBe("");
    fireEvent.click(element<HTMLButtonElement>(container, ".computer__back"));
    expect(onClose).toHaveBeenCalledTimes(1);
    fireEvent.click(settings);
    expect(onBot).toHaveBeenCalledWith("info");
  });

  it("renders the controlled tab and reports a change without owning it", () => {
    const { container, onTab } = view();
    const activity = element<HTMLButtonElement>(container, "#sidebar-activity");
    const library = element<HTMLButtonElement>(container, "#sidebar-library");
    expect(activity.getAttribute("aria-selected")).toBe("true");
    expect(library.getAttribute("aria-selected")).toBe("false");
    expect(element(container, "#sidebar-panel-activity").hasAttribute("hidden")).toBe(false);
    expect(element(container, "#sidebar-panel-library").hasAttribute("hidden")).toBe(true);
    expect(container.querySelector("[data-testid='activity-body']")).toBeTruthy();

    fireEvent.click(library);
    expect(onTab).toHaveBeenCalledWith("library");
    // The page owns the value; the click alone does not move the selection.
    expect(library.getAttribute("aria-selected")).toBe("false");
  });

  it("moves between tabs with the keyboard", () => {
    const activity = view();
    fireEvent.keyDown(element(activity.container, "#sidebar-activity"), { key: "ArrowRight" });
    expect(activity.onTab).toHaveBeenCalledTimes(1);
    expect(activity.onTab).toHaveBeenCalledWith("library");
    fireEvent.keyDown(element(activity.container, "#sidebar-activity"), { key: "End" });
    expect(activity.onTab).toHaveBeenCalledTimes(2);
    expect(activity.onTab).toHaveBeenLastCalledWith("library");
    fireEvent.keyDown(element(activity.container, "#sidebar-activity"), { key: "Home" });
    expect(activity.onTab).toHaveBeenCalledTimes(3);
    expect(activity.onTab).toHaveBeenLastCalledWith("activity");
    cleanup();

    const library = view({ tab: "library" });
    fireEvent.keyDown(element(library.container, "#sidebar-library"), { key: "ArrowLeft" });
    expect(library.onTab).toHaveBeenCalledWith("activity");
  });

  it("shows the real Library on the Library tab and hides the activity body", async () => {
    const shownCommands = commands();
    const { container } = view({ tab: "library", shownCommands });
    expect(element(container, "#sidebar-panel-activity").hasAttribute("hidden")).toBe(true);
    expect(element(container, "#sidebar-panel-library").hasAttribute("hidden")).toBe(false);
    await waitFor(() =>
      expect(element(container, ".bot-library__empty").textContent).toContain(bot.name),
    );
    expect(shownCommands.command).toHaveBeenCalledWith("page_library", { bot: "b1" });
  });

  it("hides the Shared Library filter in a personal Local Deployment and falls back to All", async () => {
    const [solo, setSolo] = createSignal(false);
    const { container } = render(() => (
      <ChatSidebar
        bot={bot}
        soloLocal={solo()}
        account={account}
        users={[]}
        commands={commands([fileOf({ name: "report.html" })])}
        pageEvents={0}
        fileEvents={0}
        tab="library"
        onTab={() => {}}
        onBot={() => {}}
        onClose={() => {}}
      >
        <div data-testid="activity-body">work</div>
      </ChatSidebar>
    ));
    await waitFor(() => expect(container.querySelector("[data-library-file]")).toBeTruthy());
    const filters = () => [
      ...container.querySelectorAll<HTMLButtonElement>(".bot-library__filters button"),
    ];
    const labels = () => filters().map((known) => known.textContent?.trim());
    const filterNamed = (name: string) =>
      filters().find((known) => known.textContent?.trim() === name);
    expect(labels()).toEqual(["All", "Pages", "Files", "Shared"]);

    flush(() => fireEvent.click(filterNamed("Shared")!));
    expect(filterNamed("Shared")?.getAttribute("aria-pressed")).toBe("true");
    expect(container.textContent).toContain("Nothing here matches this filter.");

    // A personal Local Deployment has nobody to share with: the narrowing
    // disappears and the active one falls back to All.
    flush(() => setSolo(true));
    await waitFor(() => expect(labels()).toEqual(["All", "Pages", "Files"]));
    expect(filterNamed("All")?.getAttribute("aria-pressed")).toBe("true");
    expect(container.textContent).toContain("report.html");
  });

  it("offers the owner a pencil beside the name and the whole picture as change-picture", () => {
    const { container, onBot } = view();
    const identity = element<HTMLButtonElement>(container, "[data-bot-profile-edit]");
    expect(identity.getAttribute("aria-label")).toBe("Edit name and description");
    fireEvent.click(identity);
    expect(onBot).toHaveBeenLastCalledWith("info", "identity");

    // The pencil is a row control beside the name, not a corner button of the
    // head: it must stay in the name row's flow so the name centres without it.
    expect(identity.closest(".computer__name-row")).toBeTruthy();
    expect(identity.parentElement?.classList.contains("computer__name-row")).toBe(true);
    expect(identity.closest(".computer__head--identity")).toBeTruthy();

    const picture = element<HTMLButtonElement>(container, "[data-bot-profile-picture]");
    expect(picture.getAttribute("aria-label")).toBe("Change picture");
    expect(picture.querySelector(".bav")).toBeTruthy();
    fireEvent.click(picture);
    expect(onBot).toHaveBeenLastCalledWith("info", "picture");
    // The gear still opens plain settings with no editing request.
    fireEvent.click(element<HTMLButtonElement>(container, ".computer__settings"));
    expect(onBot).toHaveBeenLastCalledWith("info");
  });

  it("keeps the picture and the name read-only for a reader who does not own the Bot", () => {
    const { container } = view({ shownBot: { ...bot, owner: "u2" } });
    expect(container.querySelector("[data-bot-profile-edit]")).toBeNull();
    expect(container.querySelector("[data-bot-profile-picture]")).toBeNull();
    expect(element(container, ".computer__bot-name").textContent).toBe("Scout");
    expect(container.querySelector(".computer__identity .bav")).toBeTruthy();
  });
});
