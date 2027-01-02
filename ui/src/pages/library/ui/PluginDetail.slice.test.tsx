// LibraryPage installed package detail, connection scope, tools/skills reads,
// package updates, and OAuth client settings slice tests backed by an isolated
// fake Space.
import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { Bot, Commands } from "@/shared/api";
import {
  bindUrl,
  browseView,
  createFakeSpace,
  type FakeSpace,
  indexEntry,
  indexPreview,
  indexState,
  oauthRedirectUri,
  signInRefusedReason,
} from "@/test/fakeSpace";
import { button, element, maybeButton, stubApi, useView, type View } from "@/test/view";
import type { LibrarySection, PluginsTab } from "../model/library";
import LibraryPage from "./LibraryPage";

const fake = createFakeSpace();
useView(fake.space);

function isLibraryEvent(kind: string): boolean {
  return (
    kind.startsWith("neha.mcp.") ||
    kind.startsWith("neha.skill.") ||
    kind.startsWith("neha.plugin.") ||
    kind.startsWith("neha.bot.")
  );
}

function click(target: HTMLElement) {
  flush(() => fireEvent.click(target));
}

function type(input: HTMLInputElement, value: string) {
  flush(() => fireEvent.input(input, { target: { value } }));
}

function fakePopup() {
  const close = vi.fn();
  return {
    popup: { closed: false, opener: null, location: { href: "" }, close } as unknown as Window,
    close,
  };
}

function packageOpenButton(view: View, id: string): HTMLButtonElement {
  const row = element<HTMLElement>(view, `[data-package="${id}"]`);
  const found = [...row.querySelectorAll<HTMLButtonElement>("button")].find(
    (candidate) => candidate.textContent?.trim() === "",
  );
  if (!found) throw new Error(`no open button for package ${id}`);
  return found;
}

async function mountDetail(options?: {
  name?: string;
  setup?: (space: FakeSpace) => void;
  soloLocal?: boolean;
}) {
  const space = fake.space;
  options?.setup?.(space);
  stubApi({ space });
  const commands = fake.createCommands();
  const [section, setSection] = createSignal<LibrarySection | null>("plugins");
  const [tab, setTab] = createSignal<PluginsTab>("added");
  const [account] = createSignal(space.account);
  const [isAdmin] = createSignal(space.account.is_admin);
  const [bots, setBots] = createSignal<Bot[]>([]);
  const [events, setEvents] = createSignal(0);
  const [openings] = createSignal(1);

  await commands.subscribe({
    onEvent: (event) => {
      if (isLibraryEvent(event.kind)) {
        setEvents((count) => count + 1);
      }
    },
  });

  const view = render(() => (
    <LibraryPage
      commands={commands as unknown as Commands}
      section={section}
      tab={tab}
      setTab={setTab}
      mobile={false}
      account={account}
      isAdmin={isAdmin}
      bots={bots}
      setBots={setBots}
      members={space.users.length}
      soloLocal={options?.soloLocal}
      events={events}
      openings={openings}
    />
  ));

  const name = options?.name ?? "g1";
  await waitFor(() =>
    expect(view.baseElement.querySelector(`[data-package="${name}"]`)).toBeTruthy(),
  );
  const manage = packageOpenButton(view, name);
  await waitFor(() => expect(manage.disabled).toBe(false));
  click(manage);
  await waitFor(() => expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy());
  return { view, space };
}

// Tools are collapsed per server until the reader opens them.
function showTools(view: View) {
  const tools = view.baseElement.querySelector('[data-group="tools"]');
  if (!tools) return;
  for (const control of tools.querySelectorAll<HTMLButtonElement>(
    'button[aria-expanded="false"]',
  )) {
    click(control);
  }
}

describe("PluginDetail slice", () => {
  it("connects an Admin's personal token with mcp_connect and no scope choice", async () => {
    const { view, space } = await mountDetail();
    expect(view.baseElement.querySelector('fieldset[aria-label="Connection access"]')).toBeNull();
    expect(view.baseElement.textContent).not.toContain("Connected by");

    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="connection_token_s2"]')).toBeTruthy(),
    );
    const token = element<HTMLInputElement>(view, 'input[name="connection_token_s2"]');
    type(token, "admin-token");
    flush(() => fireEvent.submit(element(view, '[data-connection-server="s2"] form')));

    await waitFor(() => expect(space.asked).toContain("mcp_connect"));
    expect(space.frames.find((frame) => frame.name === "mcp_connect")?.args).toEqual({
      server: "s2",
      credential: "admin-token",
    });
    expect(space.asked).not.toContain("mcp_add");
    expect(token.value).toBe("");
    expect(view.baseElement.innerHTML).not.toContain("admin-token");
  });

  it("keeps a single-member Hosted Admin on the personal connection path", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.users = [{ id: "u1", display_name: "Ada", role: "owner", authenticator: false }];
      },
    });
    expect(view.baseElement.querySelector('fieldset[aria-label="Connection access"]')).toBeNull();

    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="connection_token_s2"]')).toBeTruthy(),
    );
    type(element<HTMLInputElement>(view, 'input[name="connection_token_s2"]'), "solo-token");
    flush(() => fireEvent.submit(element(view, '[data-connection-server="s2"] form')));

    await waitFor(() => expect(space.asked).toContain("mcp_connect"));
    expect(space.frames.find((frame) => frame.name === "mcp_connect")?.args).toEqual({
      server: "s2",
      credential: "solo-token",
    });
    expect(space.asked).not.toContain("mcp_add");
  });

  it("keeps an Admin's user-scope server on the personal credential path", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.servers = s.servers.map((server) =>
          server.server === "s2" || server.server === "s3"
            ? { ...server, scope: "user", user: "u1", by: "u1", by_name: "Ada" }
            : server,
        );
      },
    });
    expect(view.baseElement.querySelector('fieldset[aria-label="Connection access"]')).toBeNull();

    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="connection_token_s2"]')).toBeTruthy(),
    );
    type(element<HTMLInputElement>(view, 'input[name="connection_token_s2"]'), "user-server-token");
    flush(() => fireEvent.submit(element(view, '[data-connection-server="s2"] form')));

    await waitFor(() => expect(space.asked).toContain("mcp_connect"));
    expect(space.frames.find((frame) => frame.name === "mcp_connect")?.args).toEqual({
      server: "s2",
      credential: "user-server-token",
    });
    expect(space.asked).not.toContain("mcp_add");
  });

  it("lets a Member reconnect and disconnect their personal credential with InlineConfirm", async () => {
    vi.spyOn(window, "open").mockReturnValue(null);
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.account.is_admin = false;
        s.account.role = "member";
        s.servers = s.servers.map((server) =>
          server.server === "s2"
            ? { ...server, connected: true, credential: "user", reason: undefined }
            : server,
        );
      },
    });

    expect(view.baseElement.querySelector('fieldset[aria-label="Connection access"]')).toBeNull();
    expect(view.baseElement.textContent).not.toContain("Connected by");
    expect(view.baseElement.querySelector('[data-connection-server="s2"]')?.textContent).toContain(
      "Connected",
    );
    click(button(view, "Sign in again"));
    await waitFor(() => expect(space.asked).toContain("mcp_sign_in_start"));
    expect(space.frames.find((frame) => frame.name === "mcp_sign_in_start")?.args).toEqual({
      server: "s2",
    });

    expect(button(view, "Cancel")).toBeTruthy();
    expect(maybeButton(view, "Disconnect Reports")).toBeNull();
    await waitFor(() => expect(button(view, "Cancel").disabled).toBe(false));
    click(button(view, "Cancel"));
    await waitFor(() => expect(button(view, "Disconnect Reports").disabled).toBe(false));
    const reads = space.asked.filter((name) => name === "mcp_list").length;
    click(button(view, "Disconnect Reports"));
    expect(space.asked).not.toContain("mcp_disconnect");
    click(button(view, "Disconnect"));
    await waitFor(() =>
      expect(space.frames.find((frame) => frame.name === "mcp_disconnect")?.args).toEqual({
        server: "s2",
      }),
    );
    await waitFor(() =>
      expect(
        view.baseElement
          .querySelector('[data-connection-server="s2"] [data-connection-state]')
          ?.getAttribute("data-connection-state"),
      ).not.toBe("connected"),
    );
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "mcp_list").length).toBeGreaterThan(reads),
    );
    expect(view.baseElement.textContent).not.toContain("Disconnect Reports");
  });

  it("shows the legacy Space credential notice and clears it only for an Admin", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.servers = s.servers.map((server) =>
          server.server === "s2" ? { ...server, legacy_space_credential: true } : server,
        );
      },
    });
    expect(view.baseElement.textContent).toContain(
      "Connections are now per-person. This server still holds a retired Space-shared credential.",
    );
    click(button(view, "Clear the legacy shared credential for Reports"));
    expect(space.asked).not.toContain("mcp_disconnect");
    click(button(view, "Clear legacy shared credential"));
    await waitFor(() =>
      expect(space.frames.find((frame) => frame.name === "mcp_disconnect")?.args).toEqual({
        server: "s2",
        clear_legacy_space: true,
      }),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).not.toContain(
        "Connections are now per-person. This server still holds a retired Space-shared credential.",
      ),
    );
  });

  it("hides the legacy Space credential notice from a Member", async () => {
    const { view } = await mountDetail({
      setup: (s) => {
        s.account.is_admin = false;
        s.account.role = "member";
        s.servers = s.servers.map((server) =>
          server.server === "s2" ? { ...server, legacy_space_credential: true } : server,
        );
      },
    });
    expect(view.baseElement.textContent).not.toContain(
      "Connections are now per-person. This server still holds a retired Space-shared credential.",
    );
    expect(view.baseElement.textContent).not.toContain("Clear legacy shared credential");
  });

  it.each([
    { label: "single-person Local", soloLocal: true, member: false, users: 1 },
    { label: "single-person Hosted", soloLocal: false, member: false, users: 1 },
    { label: "multi-member Space Admin", soloLocal: false, member: false, users: 3 },
    { label: "multi-member Space Member", soloLocal: false, member: true, users: 3 },
  ])(
    "offers no scope selector or Connected by and disconnects with InlineConfirm in $label",
    async ({ soloLocal, member, users }) => {
      const { view, space } = await mountDetail({
        soloLocal,
        setup: (s) => {
          if (member) {
            s.account.is_admin = false;
            s.account.role = "member";
          }
          if (users === 1) {
            s.users = [
              {
                id: s.account.id,
                display_name: s.account.display_name,
                role: s.account.role,
                authenticator: false,
              },
            ];
          }
          s.servers = s.servers.map((server) =>
            server.server === "s2"
              ? { ...server, connected: true, credential: "user", reason: undefined }
              : server,
          );
        },
      });
      expect(view.baseElement.querySelector('fieldset[aria-label="Connection access"]')).toBeNull();
      expect(view.baseElement.textContent).not.toContain("Connected by");

      const reads = space.asked.filter((name) => name === "mcp_list").length;
      click(button(view, "Disconnect Reports"));
      expect(space.asked).not.toContain("mcp_disconnect");
      click(button(view, "Disconnect"));
      await waitFor(() =>
        expect(space.frames.find((frame) => frame.name === "mcp_disconnect")?.args).toEqual({
          server: "s2",
        }),
      );
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "mcp_list").length).toBeGreaterThan(reads),
      );
      expect(
        view.baseElement.querySelector('[data-connection-server="s2"]')?.textContent,
      ).not.toContain("Connected");
    },
  );

  it("refreshes mcp_list on Retry without sending a credential write", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.servers = s.servers.map((server) =>
          server.server === "s2" ? { ...server, connected: false, reason: "unreachable" } : server,
        );
      },
    });
    const reads = space.asked.filter((name) => name === "mcp_list").length;

    space.servers = space.servers.map((server) =>
      server.server === "s2" ? { ...server, connected: true, reason: undefined } : server,
    );
    click(button(view, "Try again"));
    await waitFor(() =>
      expect(
        view.baseElement
          .querySelector('[data-connection-server="s2"] [data-connection-state]')
          ?.getAttribute("data-connection-state"),
      ).toBe("connected"),
    );
    expect(space.asked.filter((name) => name === "mcp_list")).toHaveLength(reads + 1);
    expect(space.asked).not.toContain("mcp_connect");
  });

  it("shows the waiting state and blocked-popup link inside the connection row, then cancels", async () => {
    vi.spyOn(window, "open").mockReturnValue(null);
    const { view } = await mountDetail({
      setup: (s) => {
        s.servers = s.servers.map((server) =>
          server.server === "s2"
            ? { ...server, connected: true, credential: "user", reason: undefined }
            : server,
        );
      },
    });
    click(button(view, "Sign in again"));
    await waitFor(() =>
      expect(
        view.baseElement.querySelector('[data-connection-server="s2"] [data-sign-in-waiting="s2"]'),
      ).toBeTruthy(),
    );
    await waitFor(() =>
      expect(
        view.baseElement.querySelector('[data-connection-server="s2"] [data-sign-in-fallback] a'),
      ).toBeTruthy(),
    );
    const row = element(view, '[data-connection-server="s2"]');
    const waiting = row.querySelector<HTMLElement>("[data-sign-in-waiting]");
    expect(waiting?.querySelector('[role="status"]')?.textContent).toContain(
      "Waiting for the browser to finish signing in…",
    );
    expect(waiting?.querySelector("a")?.getAttribute("href")).toBe(bindUrl("i1"));
    expect(row.querySelector("[data-sign-in-fallback] a")?.getAttribute("href")).toBe(
      bindUrl("i1"),
    );
    expect(element(view, "[data-sign-in-fallback]").closest('[data-connection-server="s2"]')).toBe(
      row,
    );

    click(button(view, "Cancel"));
    expect(view.baseElement.querySelector("[data-sign-in-waiting]")).toBeNull();
    expect(view.baseElement.querySelector("[data-sign-in-fallback]")).toBeNull();
    expect(button(view, "Sign in again")).toBeTruthy();
  });

  it("clears the waiting state when the browser sign-in finishes", async () => {
    vi.spyOn(window, "open").mockReturnValue(null);
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.servers = s.servers.map((server) =>
          server.server === "s2"
            ? { ...server, connected: true, credential: "user", reason: undefined }
            : server,
        );
      },
    });
    vi.useFakeTimers();
    try {
      click(button(view, "Sign in again"));
      await vi.advanceTimersByTimeAsync(0);
      expect(
        view.baseElement.querySelector('[data-connection-server="s2"] [data-sign-in-waiting="s2"]'),
      ).toBeTruthy();
      expect(
        view.baseElement.querySelector('[data-connection-server="s2"] [data-sign-in-fallback] a'),
      ).toBeTruthy();

      space.signInState = "finished";
      await vi.advanceTimersByTimeAsync(1_100);
      expect(space.asked).toContain("mcp_sign_in_status");
      expect(view.baseElement.querySelector("[data-sign-in-waiting]")).toBeNull();
      expect(view.baseElement.querySelector("[data-sign-in-fallback]")).toBeNull();
      expect(button(view, "Sign in again")).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("stops a sign-in start that answers after the page unmounts", async () => {
    const popup = fakePopup();
    vi.spyOn(window, "open").mockReturnValue(popup.popup);
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.servers = s.servers.map((server) =>
          server.server === "s2"
            ? { ...server, connected: true, credential: "user", reason: undefined }
            : server,
        );
      },
    });
    vi.useFakeTimers();
    try {
      const release = space.holdCommand("mcp_sign_in_start");
      click(button(view, "Sign in again"));
      await vi.advanceTimersByTimeAsync(0);
      view.unmount();
      release();
      await vi.advanceTimersByTimeAsync(1_000);
      expect(popup.close).toHaveBeenCalled();
      expect(space.asked).not.toContain("mcp_sign_in_status");
    } finally {
      vi.useRealTimers();
    }
  });

  it("ignores a sign-in poll that answers after Cancel", async () => {
    vi.spyOn(window, "open").mockReturnValue(null);
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.servers = s.servers.map((server) =>
          server.server === "s2"
            ? { ...server, connected: true, credential: "user", reason: undefined }
            : server,
        );
      },
    });
    vi.useFakeTimers();
    try {
      click(button(view, "Sign in again"));
      await vi.advanceTimersByTimeAsync(0);
      expect(view.baseElement.querySelector('[data-sign-in-waiting="s2"]')).toBeTruthy();
      const release = space.holdCommand("mcp_sign_in_status");
      space.signInState = "failed";
      await vi.advanceTimersByTimeAsync(1_000);
      click(button(view, "Cancel"));
      release();
      await vi.advanceTimersByTimeAsync(100);
      expect(view.baseElement.textContent).not.toContain(signInRefusedReason);
      expect(view.baseElement.querySelector('[data-sign-in-waiting="s2"]')).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("closes the earlier sign-in watch when a second sign-in starts", async () => {
    const first = fakePopup();
    const second = fakePopup();
    vi.spyOn(window, "open").mockReturnValueOnce(first.popup).mockReturnValueOnce(second.popup);
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.servers = s.servers.map((server) =>
          server.server === "s2" || server.server === "s3"
            ? {
                ...server,
                transport: "streamable-http",
                url: `https://mcp.example.com/${server.server}`,
                command: null,
                connected: true,
                credential: "user",
                reason: undefined,
              }
            : server,
        );
      },
    });
    vi.useFakeTimers();
    try {
      const s2 = element<HTMLElement>(view, '[data-connection-server="s2"]');
      const s3 = element<HTMLElement>(view, '[data-connection-server="s3"]');
      click(within(s2).getByRole("button", { name: "Sign in again" }));
      await vi.advanceTimersByTimeAsync(0);
      expect(element(view, '[data-sign-in-waiting="s2"]')).toBeTruthy();
      click(within(s3).getByRole("button", { name: "Sign in again" }));
      await vi.advanceTimersByTimeAsync(0);
      expect(element(view, '[data-sign-in-waiting="s3"]')).toBeTruthy();
      expect(view.baseElement.querySelector('[data-sign-in-waiting="s2"]')).toBeNull();
      expect(first.close).toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1_000);
      const polls = space.frames
        .filter((frame) => frame.name === "mcp_sign_in_status")
        .map((frame) => (frame.args as { sign_in: string }).sign_in);
      expect(polls).toEqual(["i2"]);
    } finally {
      vi.useRealTimers();
    }
  });

  it("enables and disables the package from its own more menu", async () => {
    const { view, space } = await mountDetail();

    click(element(view, "[data-plugins-more]"));
    await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeTruthy());
    click(button(view, "Disable"));
    await waitFor(() =>
      expect(space.packages.find((pkg) => pkg.plugin === "g1")?.enabled).toBe(false),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
        "Disabled",
      ),
    );

    click(element(view, "[data-plugins-more]"));
    await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeTruthy());
    click(button(view, "Enable"));
    await waitFor(() =>
      expect(space.packages.find((pkg) => pkg.plugin === "g1")?.enabled).toBe(true),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).not.toContain(
        "Disabled",
      ),
    );
  });

  it("keeps machine facts in collapsed technical details", async () => {
    const { view } = await mountDetail();

    const details = element<HTMLDetailsElement>(view, "[data-technical-details]");
    expect(details.open).toBe(false);
    expect(details.textContent).toContain("Content digest");
    expect(view.baseElement.querySelector("[data-preview-safety]")).toBeNull();
    click(element(view, "[data-technical-details] summary"));
    expect(details.open).toBe(true);
    expect(details.textContent).toContain("Content digest");
    expect(details.textContent).toContain("https://github.com/example/reports");
  });

  it("hides a connected public Context7 plugin's connection section through the page", async () => {
    const { view } = await mountDetail({
      name: "g-c7",
      setup: (s) => {
        s.packages = [
          ...s.packages,
          {
            plugin: "g-c7",
            name: "context7",
            version: "1.0.0",
            commit: null,
            digest: `sha256:${"7".repeat(64)}`,
            source: "builtin://official",
            enabled: true,
            servers: [
              {
                server: "s-c7",
                name: "mcp",
                transport: "streamable-http",
                url: "https://mcp.context7.com/mcp",
              },
            ],
            skills: [],
          },
        ];
        s.servers = [
          ...s.servers,
          {
            server: "s-c7",
            name: "mcp",
            url: "https://mcp.context7.com/mcp",
            scope: "space",
            user: null,
            by: "u1",
            by_name: "Ada",
            plugin: "g-c7",
            connected: true,
            credential: "none",
          },
        ];
        s.mcpTools["s-c7"] = [{ name: "resolve-library-id", description: "Look up docs." }];
      },
    });
    expect(view.baseElement.querySelector('[data-group="connections"]')).toBeNull();
    expect(view.baseElement.querySelector("[data-connection-server]")).toBeNull();
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group="tools"]')?.textContent).toContain(
        "1 tool",
      ),
    );
    showTools(view);
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group="tools"]')?.textContent).toContain(
        "resolve-library-id",
      ),
    );
  });

  it("loads tools and Skill contents only for the open package", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.servers = s.servers.map((server) =>
          server.server === "s2" ? { ...server, connected: true, reason: undefined } : server,
        );
        s.mcpTools.s2 = [{ name: "build_report", description: "Build a report." }];
      },
    });
    showTools(view);

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group="tools"]')?.textContent).toContain(
        "build_report",
      ),
    );
    expect(view.baseElement.querySelector('[data-group="tools"]')?.textContent).toContain(
      "Build a report.",
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group="skills"]')?.textContent).toContain(
        "schema.json",
      ),
    );
    expect(view.baseElement.querySelector('[data-group="skills"]')?.textContent).toContain(
      "template.md",
    );
    expect(view.baseElement.querySelector('[data-group="skills"]')?.textContent).toContain(
      "report.py",
    );
    expect(maybeButton(view, "Edit Skill")).toBeNull();
    expect(space.frames.filter((frame) => frame.name === "mcp_tools")).toEqual([
      { name: "mcp_tools", args: { server: "s2" } },
      { name: "mcp_tools", args: { server: "s3" } },
    ]);
    expect(space.timeouts.mcp_tools).toBe(15_000);
    expect(space.frames).toContainEqual({ name: "skill_detail", args: { skill: "k1" } });
  });

  it("shows an unreachable server's connection failure without a duplicate tools prompt", async () => {
    const { view } = await mountDetail({
      setup: (s) => {
        s.servers = s.servers.map((server) =>
          server.server === "s2" ? { ...server, connected: false, reason: "unreachable" } : server,
        );
      },
    });

    await waitFor(() =>
      expect(
        view.baseElement.querySelector('[data-connection-server="s2"]')?.textContent,
      ).toContain("Connection failed"),
    );
    expect(view.baseElement.querySelector('[data-tool-server="s2"]')).toBeNull();
    expect(view.baseElement.querySelector('[data-connection-server="s2"]')?.textContent).toContain(
      "The server could not be reached. Check the address and try again.",
    );
  });

  it("rereads tools when details reopen after the server recovers", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.mcpTools.s2 = [{ name: "recovered_report", description: "Build a recovered report." }];
      },
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-connection-server="s2"]')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector('[data-tool-server="s2"]')).toBeNull();
    const reads = space.frames.filter(
      (frame) => frame.name === "mcp_tools" && (frame.args as { server?: string })?.server === "s2",
    ).length;

    space.servers = space.servers.map((server) =>
      server.server === "s2" ? { ...server, connected: true, reason: undefined } : server,
    );
    fake.emit("neha.mcp.server.updated", { server: "s2" });
    await waitFor(() =>
      expect(
        view.baseElement
          .querySelector('[data-connection-server="s2"] [data-connection-state]')
          ?.getAttribute("data-connection-state"),
      ).toBe("connected"),
    );
    click(element(view, "[data-plugins-back]"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-package-detail]")).toBeNull());
    expect(within(view.baseElement).getByRole("heading", { level: 1 }).textContent).toBe("Plugins");
    expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy();
    const manage = packageOpenButton(view, "g1");
    await waitFor(() => expect(document.activeElement).toBe(manage));
    click(manage);
    await waitFor(() =>
      expect(
        view.baseElement.querySelector('[data-tool-server="s2"] button[aria-expanded]'),
      ).toBeTruthy(),
    );
    showTools(view);

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-tool-server="s2"]')?.textContent).toContain(
        "recovered_report",
      ),
    );
    expect(
      space.frames.filter(
        (frame) =>
          frame.name === "mcp_tools" && (frame.args as { server?: string })?.server === "s2",
      ).length,
    ).toBeGreaterThan(reads);
  });

  it("loads one omitted script from a truncated Skill detail", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        const base = s.skills[0];
        if (!base) throw new Error("the fake Space has no package Skill");
        s.skills = [
          {
            ...base,
            scripts: Array.from({ length: 20 }, (_, index) => ({
              name: `script-${index + 1}.py`,
              sha256: `sha256:script-${index + 1}`,
            })),
          },
        ];
      },
    });

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group="skills"]')?.textContent).toContain(
        "Some script contents are not loaded.",
      ),
    );
    const row = element(view, '[data-package-skill-detail="k1"] [data-script-name="script-20.py"]');
    const load = [...row.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Load",
    );
    if (!load) throw new Error("no Load button for the omitted script");
    click(load);

    await waitFor(() => expect(row.querySelector("pre")?.textContent).toContain("print("));
    expect(space.frames).toContainEqual({
      name: "skill_detail",
      args: { skill: "k1", script: "script-20.py" },
    });
    expect(document.activeElement).toBe(row.querySelector("pre"));
  });

  it("shows tool and Skill read failures and lets the reader retry", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.refuse.mcp_tools = "The tool list is too large.";
        s.refuse.skill_detail = "The Skill is too large.";
      },
    });

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-tool-server="s3"]')?.textContent).toContain(
        "The tool list is too large.",
      ),
    );
    await waitFor(() =>
      expect(
        view.baseElement.querySelector('[data-package-skill-detail="k1"]')?.textContent,
      ).toContain("The Skill is too large."),
    );

    delete space.refuse.mcp_tools;
    delete space.refuse.skill_detail;
    const toolRetry = [
      ...view.baseElement.querySelectorAll<HTMLButtonElement>('[data-tool-server="s3"] button'),
    ].find((known) => known.textContent?.trim() === "Try again");
    if (!toolRetry) throw new Error("no tool retry button");
    click(toolRetry);
    await waitFor(() =>
      expect(
        view.baseElement.querySelector('[data-tool-server="s3"] button[aria-expanded]'),
      ).toBeTruthy(),
    );
    showTools(view);
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-tool-server="s3"]')?.textContent).toContain(
        "write_report",
      ),
    );

    const skillRetry = [
      ...view.baseElement.querySelectorAll<HTMLButtonElement>(
        '[data-package-skill-detail="k1"] button',
      ),
    ].find((known) => known.textContent?.trim() === "Try again");
    if (!skillRetry) throw new Error("no Skill retry button");
    click(skillRetry);
    await waitFor(() =>
      expect(
        view.baseElement.querySelector('[data-package-skill-detail="k1"]')?.textContent,
      ).toContain("report.py"),
    );
  });

  it("rejects an index update whose manifest is not newer than the installed version", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.indexPreviews["https://index.example.com reports"] = indexPreview(
          indexEntry({ name: "reports", version: "1.3.0" }),
          { version: "1.1.0" },
        );
      },
    });

    click(button(view, "Update"));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain(
        "The index does not declare a newer plugin version.",
      ),
    );
    expect(space.asked).not.toContain("plugin_install_index");
    expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain("1.2.0");
  });

  it("updates an installed built-in package when only its content digest changed", async () => {
    const oldDigest = `sha256:${"1".repeat(64)}`;
    const preview = indexPreview(indexEntry({ index: 0, name: "coding", version: "1.0.0" }), {
      source: "builtin://official",
      version: "1.0.0",
      author: "Neha",
      servers: [],
      skills: [{ skill: null, name: "coding", description: "Coding skill." }],
      skipped: [],
    });
    const { view, space } = await mountDetail({
      name: "g2",
      setup: (s) => {
        s.browse = browseView(
          [indexState({ url: "builtin://official" })],
          [
            indexEntry({
              index: 0,
              name: "coding",
              version: "1.0.0",
              installed: true,
              installed_version: "1.0.0",
              update_available: true,
            }),
          ],
        );
        s.indexPreviews["builtin://official coding"] = preview;
        s.packages = [
          ...s.packages,
          {
            plugin: "g2",
            name: "coding",
            version: "1.0.0",
            commit: null,
            digest: oldDigest,
            source: "builtin://official",
            enabled: true,
            servers: [],
            skills: [{ skill: "k2", name: "coding" }],
          },
        ];
        s.skills = [
          ...s.skills,
          {
            id: "k2",
            name: "coding",
            description: "Coding skill.",
            body: "",
            scripts: [],
            references: [],
            assets: [],
            library: "space",
            bot: null,
            plugin: "g2",
          },
        ];
        s.packageOrigins.g2 = "builtin://official";
      },
    });

    click(button(view, "Update"));
    await waitFor(() =>
      expect(space.packages.find((pkg) => pkg.plugin === "g2")?.digest).toBe(preview.digest),
    );
    expect(space.frames.find((frame) => frame.name === "plugin_install_index")?.args).toEqual({
      index: "builtin://official",
      name: "coding",
      expected_digest: preview.digest,
      expected_source: "builtin://official",
      expected_installed_digest: oldDigest,
    });
    await waitFor(() => expect(maybeButton(view, "Update")).toBeNull());
    expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy();
  });

  it("still rejects an external index update that offers the installed version", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.indexPreviews["https://index.example.com reports"] = indexPreview(
          indexEntry({ name: "reports", version: "1.3.0" }),
          { version: "1.2.0" },
        );
      },
    });

    click(button(view, "Update"));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain(
        "The index does not declare a newer plugin version.",
      ),
    );
    expect(space.asked).not.toContain("plugin_install_index");
  });

  it("gives a changed server URL a new id and clears its credential and Bot binding", async () => {
    const preview = indexPreview(indexEntry({ name: "reports", version: "1.3.0" }));
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.indexPreviews["https://index.example.com reports"] = {
          ...preview,
          servers: preview.servers.map((server) =>
            server.name === "Reports"
              ? { ...server, url: "https://mcp.example.com/new-reports" }
              : server,
          ),
        };
        s.servers = s.servers.map((server) =>
          server.server === "s2"
            ? { ...server, connected: true, credential: "space", reason: undefined }
            : server,
        );
        s.bot.mcps = ["s2"];
      },
    });

    click(button(view, "Update"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
        "1.3.0",
      ),
    );
    const installed = space.packages.find((pkg) => pkg.plugin === "g1");
    const reports = installed?.servers.find((server) => server.name === "Reports");
    expect(reports?.server).not.toBe("s2");
    expect(space.servers.find((server) => server.server === reports?.server)?.credential).toBe(
      "none",
    );
    expect(space.bot.mcps).not.toContain("s2");
  });

  it("keeps the server id and credential when only its headers change", async () => {
    const preview = indexPreview(indexEntry({ name: "reports", version: "1.3.0" }));
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.indexPreviews["https://index.example.com reports"] = {
          ...preview,
          servers: preview.servers.map(
            (server) =>
              ({
                ...server,
                headers: { "X-Test": "changed" },
              }) as (typeof preview.servers)[number],
          ),
        };
        s.servers = s.servers.map((server) =>
          server.server === "s2"
            ? { ...server, connected: true, credential: "space", reason: undefined }
            : server,
        );
        s.bot.mcps = ["s2"];
      },
    });

    click(button(view, "Update"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
        "1.3.0",
      ),
    );
    expect(space.packages.find((pkg) => pkg.plugin === "g1")?.servers[0]?.server).toBe("s2");
    expect(space.servers.find((server) => server.server === "s2")?.credential).toBe("space");
    expect(space.bot.mcps).toContain("s2");
  });

  it("rejects a cross-source update and keeps the version, credential, and Bot binding", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.packageOrigins.g1 = "https://other.example.com";
        s.packages = s.packages.map((pkg) =>
          pkg.plugin === "g1" ? { ...pkg, enabled: false } : pkg,
        );
        s.servers = s.servers.map((server) =>
          server.server === "s2"
            ? { ...server, connected: true, credential: "space", reason: undefined }
            : server,
        );
        s.bot.mcps = ["s2"];
      },
    });
    const release = space.holdCommand("plugin_install_index");

    try {
      click(button(view, "Update"));
      await waitFor(() => expect(space.holds.plugin_install_index?.length ?? 0).toBe(0));
      release();
      await waitFor(() =>
        expect(view.baseElement.textContent).toContain(
          "The installed plugin changed before the update could finish.",
        ),
      );
      const installed = space.packages.find((pkg) => pkg.plugin === "g1");
      expect(installed?.version).toBe("1.2.0");
      expect(installed?.enabled).toBe(false);
      expect(installed?.servers[0]?.server).toBe("s2");
      expect(space.servers.find((server) => server.server === "s2")).toMatchObject({
        connected: true,
        credential: "space",
      });
      expect(space.bot.mcps).toContain("s2");
      expect(button(view, "Update")).toBeTruthy();
    } finally {
      release();
    }
  });

  it("keeps the current package page and shows an update refusal", async () => {
    const { view } = await mountDetail({
      setup: (s) => {
        s.refuse.plugin_install_index = "update refused";
      },
    });

    click(button(view, "Update"));
    await waitFor(() => expect(view.baseElement.textContent).toContain("update refused"));
    expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain("1.2.0");
    expect(button(view, "Update")).toBeTruthy();
  });

  it("runs only one update while its first detail read is in flight", async () => {
    const { view, space } = await mountDetail();
    const release = space.holdCommand("plugin_detail");
    try {
      const update = button(view, "Update");
      fireEvent.click(update);
      fireEvent.click(update);
      await waitFor(() => expect(space.holds.plugin_detail?.length ?? 0).toBe(0));
      expect(space.frames.filter((frame) => frame.name === "plugin_install_index")).toHaveLength(1);
      expect(element(view, "[data-package-detail]").getAttribute("aria-busy")).toBe("true");

      release();
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
          "1.3.0",
        ),
      );
      expect(space.frames.filter((frame) => frame.name === "plugin_install_index")).toHaveLength(1);
    } finally {
      release();
    }
  });
});

// The OAuth client an HTTP server signs in with is an Admin's business: the
// one-button sign-in stays unchanged, and the settings only unfold on request.
describe("OAuth client settings slice", () => {
  afterEach(() => {
    Reflect.deleteProperty(navigator, "clipboard");
  });

  function clipboard(writeText: ReturnType<typeof vi.fn>) {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
  }

  async function openOAuth(view: View, space: FakeSpace, server = "s2"): Promise<HTMLElement> {
    const toggle = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>(`[data-oauth-toggle="${server}"]`);
      expect(found).toBeTruthy();
      return found as HTMLElement;
    });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    click(toggle);
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_info"));
    const panel = element<HTMLElement>(view, `[data-oauth-settings="${server}"]`);
    await waitFor(() => expect(panel.textContent).not.toContain("Reading the OAuth settings"));
    return panel;
  }

  it("lets an Admin save and clear a client without keeping the secret", async () => {
    const { view, space } = await mountDetail();

    // Discovery needs a client, so the row opens the token form without
    // flashing Sign in; the OAuth settings entry stays explicit.
    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="connection_token_s2"]')).toBeTruthy(),
    );
    expect(maybeButton(view, "Sign in")).toBeNull();
    expect(view.baseElement.querySelector('[data-oauth-toggle="s3"]')).toBeNull();

    const panel = await openOAuth(view, space);
    expect(panel.textContent).toContain(
      "Browser sign-in needs an OAuth client configured here, or use the access token field above to connect.",
    );
    expect(panel.textContent).toContain("No OAuth client is configured yet.");
    expect(panel.textContent).toContain(oauthRedirectUri());

    const admin = element<HTMLDetailsElement>(view, '[data-oauth-admin="s2"]');
    const summary = element<HTMLElement>(view, '[data-oauth-admin="s2"] summary');
    expect(admin.open).toBe(false);
    expect(summary.getAttribute("aria-expanded")).toBe("false");
    click(summary);
    expect(admin.open).toBe(true);
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    const secret = element<HTMLInputElement>(view, 'input[name="oauth_admin_client_secret_s2"]');
    type(element<HTMLInputElement>(view, 'input[name="oauth_admin_client_id_s2"]'), "client-123");
    type(secret, "client-secret-xyz");
    type(
      element<HTMLInputElement>(view, 'input[name="oauth_admin_client_scopes_s2"]'),
      "read write",
    );
    expect(secret.type).toBe("password");
    expect(secret.getAttribute("autocomplete")).toBe("off");

    flush(() => fireEvent.submit(element(view, '[data-form="oauth_admin-client-s2"]')));
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_client_set"));
    expect(space.frames.find((frame) => frame.name === "mcp_oauth_client_set")?.args).toEqual({
      server: "s2",
      scope: "space",
      client_id: "client-123",
      client_secret: "client-secret-xyz",
      scopes: "read write",
      auth_method: "client_secret_basic",
      send_resource: true,
    });
    // The secret leaves the field before the answer arrives and no later read
    // can show it again.
    await waitFor(() => expect(secret.value).toBe(""));
    expect(view.baseElement.innerHTML).not.toContain("client-secret-xyz");

    // The write refreshes mcp_list; the open panel and Admin disclosure stay
    // open, read the saved public metadata, and drop the hint.
    await waitFor(() =>
      expect(space.servers.find((server) => server.server === "s2")?.oauth_client).toMatchObject({
        client_id: "client-123",
        has_secret: true,
        scopes: "read write",
        source: "space",
      }),
    );
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain("client-123"),
    );
    expect(element<HTMLDetailsElement>(view, '[data-oauth-admin="s2"]').open).toBe(true);
    const saved = element(view, '[data-oauth-settings="s2"]');
    expect(saved.textContent).toContain("This Space");
    expect(saved.textContent).toContain("Saved");
    expect(saved.textContent).not.toContain("Browser sign-in needs an OAuth client");
    // Once OAuth client configuration makes browser sign-in ready, Sign in reappears.
    await waitFor(() => expect(maybeButton(view, "Sign in")).toBeTruthy());

    // Clearing takes two presses, then the server is unconfigured again and
    // the hint returns.
    await waitFor(() => expect(button(view, "Clear client").disabled).toBe(false));
    click(button(view, "Clear client"));
    expect(space.asked).not.toContain("mcp_oauth_client_clear");
    await waitFor(() => expect(button(view, "Clear client").disabled).toBe(false));
    click(button(view, "Clear client"));
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_client_clear"));
    expect(space.frames.find((frame) => frame.name === "mcp_oauth_client_clear")?.args).toEqual({
      server: "s2",
      scope: "space",
    });
    await waitFor(() =>
      expect(space.servers.find((server) => server.server === "s2")?.oauth_client).toBeUndefined(),
    );
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain(
        "No OAuth client is configured yet.",
      ),
    );
    const cleared = element(view, '[data-oauth-settings="s2"]');
    expect(cleared.textContent).toContain("Browser sign-in needs an OAuth client");
    expect(element<HTMLDetailsElement>(view, '[data-oauth-admin="s2"]').open).toBe(true);
    // Once the OAuth client is cleared and sign-in requires a client again,
    // Sign in stays hidden and the Access Token form is ready.
    expect(maybeButton(view, "Sign in")).toBeNull();
    expect(view.baseElement.querySelector('input[name="connection_token_s2"]')).toBeTruthy();
  });

  it("lets a Member configure their own OAuth app and keeps the Space app hidden", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.account.is_admin = false;
        s.account.role = "member";
      },
    });

    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="connection_token_s2"]')).toBeTruthy(),
    );
    const toggle = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>('[data-oauth-toggle="s2"]');
      expect(found).toBeTruthy();
      return found as HTMLElement;
    });
    click(toggle);
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain("My OAuth app"),
    );
    expect(view.baseElement.querySelector('[data-oauth-admin="s2"]')).toBeNull();
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-token-preferred]")).toBeTruthy(),
    );
    expect(view.baseElement.textContent).toContain("open OAuth client settings to configure");

    type(element<HTMLInputElement>(view, 'input[name="oauth_client_id_s2"]'), "member-client");
    click(button(view, "No secret"));
    flush(() => fireEvent.submit(element(view, '[data-form="oauth-client-s2"]')));
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_client_set"));
    expect(space.frames.find((frame) => frame.name === "mcp_oauth_client_set")?.args).toEqual({
      server: "s2",
      scope: "user",
      client_id: "member-client",
      client_secret: null,
      scopes: null,
      auth_method: "none",
      send_resource: true,
    });
    await waitFor(() =>
      expect(space.servers.find((server) => server.server === "s2")?.oauth_client).toMatchObject({
        client_id: "member-client",
        source: "user",
      }),
    );
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain("member-client"),
    );

    await waitFor(() => expect(button(view, "Remove my app").disabled).toBe(false));
    click(button(view, "Remove my app"));
    await waitFor(() => expect(button(view, "Remove my app").disabled).toBe(false));
    click(button(view, "Remove my app"));
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_client_clear"));
    expect(space.frames.find((frame) => frame.name === "mcp_oauth_client_clear")?.args).toEqual({
      server: "s2",
      scope: "user",
    });
    await waitFor(() =>
      expect(space.servers.find((server) => server.server === "s2")?.oauth_client).toBeUndefined(),
    );
    expect(view.baseElement.querySelector('[data-oauth-admin="s2"]')).toBeNull();
  });

  it("lets a personal server's owner save and clear its OAuth app", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.servers = s.servers.map((server) =>
          server.server === "s2" || server.server === "s3"
            ? { ...server, scope: "user", user: "u1", by: "u1", by_name: "Ada" }
            : server,
        );
      },
    });
    expect(view.baseElement.querySelector('fieldset[aria-label="Connection access"]')).toBeNull();
    const panel = await openOAuth(view, space);
    expect(view.baseElement.querySelector('[data-oauth-admin="s2"]')).toBeNull();
    expect(panel.querySelector("h4")).toBeNull();
    expect(panel.textContent).toContain("No OAuth client is configured yet.");

    type(element<HTMLInputElement>(view, 'input[name="oauth_client_id_s2"]'), "personal-client");
    click(button(view, "No secret"));
    flush(() => fireEvent.submit(element(view, '[data-form="oauth-client-s2"]')));
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_client_set"));
    expect(space.frames.find((frame) => frame.name === "mcp_oauth_client_set")?.args).toEqual({
      server: "s2",
      scope: "user",
      client_id: "personal-client",
      client_secret: null,
      scopes: null,
      auth_method: "none",
      send_resource: true,
    });
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain("personal-client"),
    );
    await waitFor(() => expect(button(view, "Clear client").disabled).toBe(false));
    click(button(view, "Clear client"));
    await waitFor(() => expect(button(view, "Clear client").disabled).toBe(false));
    click(button(view, "Clear client"));
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_client_clear"));
    expect(space.frames.find((frame) => frame.name === "mcp_oauth_client_clear")?.args).toEqual({
      server: "s2",
      scope: "user",
    });
  });

  it("copies the redirect URI and announces it", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    clipboard(writeText);
    const { view, space } = await mountDetail();
    await openOAuth(view, space);
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain(oauthRedirectUri()),
    );

    const copy = element<HTMLButtonElement>(view, 'button[aria-label="Copy redirect URI"]');
    click(copy);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(oauthRedirectUri()));
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain(
        "Redirect URI copied",
      ),
    );
  });

  it("shows a fixed fallback while the client form keeps working", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        s.refuse.mcp_oauth_info = "OAuth discovery is unavailable";
      },
    });
    const toggle = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>('[data-oauth-toggle="s2"]');
      expect(found).toBeTruthy();
      return found as HTMLElement;
    });
    click(toggle);
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain(
        "The OAuth settings for this server could not be read.",
      ),
    );
    // The page banner carries the Space's reason; the form does not wait on
    // the failed read.
    expect(view.baseElement.textContent).toContain("OAuth discovery is unavailable");

    type(element<HTMLInputElement>(view, 'input[name="oauth_client_id_s2"]'), "manual-client");
    click(button(view, "No secret"));
    flush(() => fireEvent.submit(element(view, '[data-form="oauth-client-s2"]')));
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_client_set"));
    expect(space.frames.find((frame) => frame.name === "mcp_oauth_client_set")?.args).toEqual({
      server: "s2",
      scope: "user",
      client_id: "manual-client",
      client_secret: null,
      scopes: null,
      auth_method: "none",
      send_resource: true,
    });
  });

  it("shows a deployment client as context for the Space", async () => {
    const { view, space } = await mountDetail({
      setup: (s) => {
        const client: NonNullable<(typeof s.servers)[number]["oauth_client"]> = {
          client_id: "deployed-client",
          has_secret: true,
          auth_method: "client_secret_basic",
          send_resource: true,
          source: "deployment",
        };
        s.servers = s.servers.map((server) =>
          server.server === "s2" ? { ...server, oauth_client: client } : server,
        );
      },
    });
    const panel = await openOAuth(view, space);

    expect(panel.textContent).toContain("deployed-client");
    expect(panel.textContent).toContain("The deployment");
    expect(panel.textContent).toContain("The deployment provides this client.");
    expect(maybeButton(view, "Clear client")).toBeNull();
    expect(button(view, "Sign in")).toBeTruthy();
  });
});
