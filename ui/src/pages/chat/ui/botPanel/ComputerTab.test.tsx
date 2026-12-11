import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Commands, Computer } from "@/shared/api";
import { setLocale, useCatalogs } from "@/shared/i18n";
import { botUsageOf } from "@/test/fakeSpace";
import ComputerTab from "./ComputerTab";

const home: Computer = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  workspace: "/work",
  name: "Studio Laptop",
  sharing: "exclusive",
  space: false,
  screen: false,
  app_control: false,
  permissions: [],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  supports_cwd: false,
  path_style: "posix",
};

const laptop: Computer = {
  ...home,
  id: "p2",
  online: false,
  workspace: "/Users/ada",
  name: "My MacBook",
};

const travel: Computer = { ...home, id: "p3", name: "Travel Laptop" };

const hosted: Computer = { ...home, id: "h1", kind: "hosted", name: "Hosted One", space: true };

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

// A Bot that may use a second Local Computer: the Space lists it as granted
// while the per-Computer access answers its folders and full access.
const grantedBot: Bot = {
  ...bot,
  granted_computers: ["p2"],
  computer_access: {
    p1: { full_access: false, grants: [], read_grants: [] },
    p2: { full_access: true, grants: ["/Volumes/Work"], read_grants: ["/Volumes/Notes"] },
  },
};

function renderTab(shown: Bot, computers: Computer[] = [home, laptop, hosted]) {
  const command = vi.fn(async () => ({}));
  const commands = { command } as unknown as Commands;
  const view = render(() => (
    <ComputerTab
      computer={() => computers.find((known) => known.id === shown.computer) ?? null}
      bot={() => shown}
      commands={commands}
      computers={() => computers}
      isOwner={() => true}
      busy={() => false}
      target={() => ""}
      armedMove={() => false}
      armedReset={() => false}
      armedFull={() => false}
      fullWanted={() => null}
      grant={() => ""}
      readGrant={() => ""}
      patch={() => {}}
      move={() => {}}
      reset={() => {}}
      fullAccess={() => {}}
      addGrant={() => {}}
      addReadGrant={() => {}}
      onGrantRemove={() => {}}
      onReadGrantRemove={() => {}}
    />
  ));
  return { view, command };
}

beforeAll(async () => {
  setLocale("en-US");
  await useCatalogs("botGrants");
});
beforeEach(() => setLocale("en-US"));
afterEach(cleanup);

describe("ComputerTab Computer Grants", () => {
  it("lists a granted Local Computer and removes it through the grant command", async () => {
    const { view, command } = renderTab(grantedBot);
    const section = view.container.querySelector<HTMLElement>(
      'section[aria-label="Granted computers"]',
    );
    expect(section).not.toBeNull();
    expect(section?.textContent).toContain("My MacBook");
    expect(section?.textContent).toContain("Local · Offline");
    expect(section?.textContent).toContain("/Volumes/Work");
    expect(section?.textContent).toContain("/Volumes/Notes");
    expect(section?.textContent).toContain("Full access is on.");

    fireEvent.click(view.getByLabelText("Remove access to My MacBook"));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_grant_remove", {
        computer: "p2",
        bot: "b1",
      }),
    );
    // The panel shows the grant as gone before the Space's read lands: the
    // Computer leaves the granted list and becomes an add candidate again.
    await waitFor(() => {
      expect(view.queryByLabelText("Remove access to My MacBook")).toBeNull();
      expect(view.container.textContent).not.toContain("/Volumes/Work");
    });
  });

  it("adds a candidate Local Computer through the grant command", async () => {
    const { view, command } = renderTab(grantedBot, [home, laptop, travel, hosted]);
    const select = view.container.querySelector<HTMLSelectElement>('select[name="grant_computer"]');
    expect(select).not.toBeNull();
    const values = [...(select?.options ?? [])].map((option) => option.value);
    // The Home Computer belongs to the panel above, a Hosted Computer takes no
    // grant, and a granted Computer is already listed.
    expect(values).toEqual(["", "p3"]);

    flush(() => fireEvent.change(select as HTMLSelectElement, { target: { value: "p3" } }));
    fireEvent.submit((select as HTMLSelectElement).closest("form") as HTMLFormElement);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_grant_add", {
        computer: "p3",
        bot: "b1",
      }),
    );
    await waitFor(() => expect(view.container.textContent).toContain("Travel Laptop"));
    expect(view.container.textContent).toContain("No extra folders");
  });

  it("keeps a single-Computer Bot's panel unchanged", () => {
    const { view, command } = renderTab(bot, [home]);
    expect(view.container.textContent).not.toContain("Granted computers");
    expect(view.container.querySelector('section[aria-label="Granted computers"]')).toBeNull();
    expect(command).not.toHaveBeenCalled();
  });
});
