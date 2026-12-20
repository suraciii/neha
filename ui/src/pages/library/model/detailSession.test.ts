import { createRoot, createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Bot, McpServer, PackageView } from "@/shared/api";
import { createDetailSession } from "./detailSession";

function bot(id: string, mcps: string[] = [], skills: string[] = []): Bot {
  return { id, name: id.toUpperCase(), owner: "u1", mcps, skills } as Bot;
}

function server(connected: boolean): McpServer {
  return {
    server: "s1",
    name: "Search",
    url: "https://mcp.example.com/search",
    scope: "user",
    user: "u1",
    by: "u1",
    by_name: "Ada",
    connected,
    credential: connected ? "user" : "none",
  } as McpServer;
}

function page(overrides: Partial<PackageView> = {}): PackageView {
  return {
    plugin: "g1",
    enabled: true,
    name: "search",
    version: "1.0.0",
    description: null,
    author: null,
    homepage: null,
    digest: "sha256:1",
    commit: null,
    source: "https://index.example.com/search",
    engines: null,
    compatible: true,
    icon: null,
    preview: null,
    servers: [
      {
        server: "s1",
        name: "Search",
        transport: "streamable-http",
        url: "https://mcp.example.com/search",
        command: null,
      },
    ],
    skills: [],
    skipped: [],
    ...overrides,
  };
}

async function settle() {
  for (let turn = 0; turn < 6; turn += 1) await Promise.resolve();
  flush();
}

function harness(initialBots: Bot[], initialServers: McpServer[] = [server(true)]) {
  const [bots, setBotsSignal] = createSignal(initialBots);
  const [servers, setServers] = createSignal(initialServers);
  const [packageView, setPackageView] = createSignal<PackageView | null>(page());
  const [libraryBusy, setLibraryBusy] = createSignal(false);
  const setBot = vi.fn(async () => true);
  const setBots = vi.fn(async () => true);
  let session!: ReturnType<typeof createDetailSession>;
  const dispose = createRoot((disposeRoot) => {
    session = createDetailSession({
      accountId: () => "u1",
      bots,
      servers,
      packageView,
      libraryBusy,
      setBot,
      setBots,
    });
    return disposeRoot;
  });
  return {
    session,
    setBot,
    setBots,
    updateBots: setBotsSignal,
    updateServers: setServers,
    updatePackage: setPackageView,
    updateBusy: setLibraryBusy,
    dispose,
  };
}

describe("detail session", () => {
  it("auto-enables a fresh install once for a sole Bot and Undo does not turn it back on", async () => {
    const { session, setBot, updateServers, dispose } = harness([bot("b1")], [server(false)]);
    try {
      session.actions.startInstalled(page());
      await settle();
      expect(setBot).not.toHaveBeenCalled();
      expect(session.automaticBot()).toBeNull();

      updateServers([server(true)]);
      await settle();
      expect(setBot).toHaveBeenCalledTimes(1);
      expect(setBot).toHaveBeenCalledWith("b1", ["s1"], [], true);
      expect(session.automaticBot()).toBe("b1");
      expect(session.automaticBotName()).toBe("B1");

      await session.actions.undoAutomatic();
      expect(setBot).toHaveBeenLastCalledWith("b1", ["s1"], [], false);
      expect(session.automaticBot()).toBeNull();

      updateServers([server(false)]);
      updateServers([server(true)]);
      await settle();
      expect(setBot).toHaveBeenCalledTimes(2);
    } finally {
      dispose();
    }
  });

  it("never auto-enables several Bots or an already installed detail", async () => {
    const first = harness([bot("b1"), bot("b2")]);
    try {
      first.session.actions.startInstalled(page());
      await settle();
      expect(first.setBot).not.toHaveBeenCalled();
    } finally {
      first.dispose();
    }
    const second = harness([bot("b1")]);
    try {
      second.session.actions.openDetail();
      await settle();
      expect(second.setBot).not.toHaveBeenCalled();
    } finally {
      second.dispose();
    }
  });

  it("waits for the library to become writable before auto-enabling", async () => {
    const { session, setBot, updateBusy, dispose } = harness([bot("b1")], [server(true)]);
    try {
      updateBusy(true);
      session.actions.startInstalled(page());
      await settle();
      expect(setBot).not.toHaveBeenCalled();
      updateBusy(false);
      await settle();
      expect(setBot).toHaveBeenCalledTimes(1);
    } finally {
      dispose();
    }
  });

  it("enables only the Bots missing the whole package in Enable all", async () => {
    const { session, setBots, dispose } = harness([
      bot("b1", ["s1"], []),
      bot("b2"),
      bot("b3", ["s1"], []),
    ]);
    try {
      session.actions.openDetail();
      expect(await session.actions.enableAll()).toBe(true);
      expect(setBots).toHaveBeenCalledWith(["b2"], ["s1"], [], true);
    } finally {
      dispose();
    }
  });

  it("clears the automatic mark when its Bot is switched off by hand", async () => {
    const { session, dispose } = harness([bot("b1")]);
    try {
      session.actions.startInstalled(page());
      await settle();
      expect(session.automaticBot()).toBe("b1");
      await session.actions.setBot("b1", false);
      expect(session.automaticBot()).toBeNull();
    } finally {
      dispose();
    }
  });
});
