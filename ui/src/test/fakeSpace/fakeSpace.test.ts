// Proves that `createFakeSpace()` instances are completely isolated across
// bots, boards, vaults, gates, command streams, HTTP file serving, and the
// backwards-compatible default `space` singleton.

import { afterEach, describe, expect, it, vi } from "vitest";
import { spaceEndpoints } from "@/generated/endpoints";
import type { RecordEvent } from "@/shared/api";
import { api } from "@/shared/http";
import {
  createFakeSpace,
  FakeCommands,
  serveFiles,
  space as singletonSpace,
} from "@/test/fakeSpace";
import { stubApi } from "@/test/view";

afterEach(() => {
  vi.restoreAllMocks();
  singletonSpace.reset();
});

describe("createFakeSpace() instance isolation", () => {
  it("starts fresh instances with the same default providers and models as post-reset", () => {
    const fresh = createFakeSpace();
    const afterReset = createFakeSpace();
    afterReset.reset();
    expect(fresh.space.providers).toEqual(afterReset.space.providers);
    expect(fresh.space.models).toEqual(afterReset.space.models);
    expect(fresh.space.providers).toHaveLength(1);
    expect(fresh.space.models).toHaveLength(1);
  });

  it("isolates bots, bot registry counts, templates, and fixture mutations", async () => {
    const first = createFakeSpace();
    const second = createFakeSpace();
    const firstCmd = first.createCommands();
    const secondCmd = second.createCommands();

    first.space.bot.name = "Alpha";
    first.space.computer.online = false;
    first.space.account.is_admin = false;

    const created = await firstCmd.command("bot_create", { name: "Builder" });
    expect(created.bot.id).toBe("b-made-1");

    const secondCreated = await secondCmd.command("bot_create", { name: "Reviewer" });
    // Independent botCounts means second starts at b-made-1 too, with no collision.
    expect(secondCreated.bot.id).toBe("b-made-1");

    const firstBots = await firstCmd.command("bot_list");
    const secondBots = await secondCmd.command("bot_list");
    expect(firstBots.map((bot) => bot.name)).toEqual(["Alpha", "Builder"]);
    expect(secondBots.map((bot) => bot.name)).toEqual(["Scout", "Reviewer"]);

    // botTemplates reads ctx.botRegistry, not a module-level singleton.
    const statusFirst = await firstCmd.command("bot_template_status", { bot: "b-made-1" });
    expect(statusFirst.bot).toBe("b-made-1");
    expect(first.space.templateLinkReads).toEqual(["b-made-1"]);
    expect(second.space.templateLinkReads).toEqual([]);

    expect(second.space.computer.online).toBe(true);
    expect(second.space.account.is_admin).toBe(true);
    expect(singletonSpace.bot.name).toBe("Scout");
    expect(singletonSpace.asked).toEqual([]);
  });

  it("isolates boards, tasks, and vaults including vault list holds", async () => {
    const first = createFakeSpace();
    const second = createFakeSpace();
    const firstCmd = first.createCommands();
    const secondCmd = second.createCommands();

    const board = await firstCmd.command("board_create", {
      name: "Ops",
      users: [],
      bots: [],
      claimants: [],
      tags: [],
      public: false,
    });
    const createdTask = await firstCmd.command("task_create", {
      group: board.board,
      title: "Ship it",
      text: "Ship it",
      tags: [],
      needs: [],
    });
    expect(
      (await firstCmd.command("board_list", { archived: false })).map((row) => row.name),
    ).toEqual(["Ops"]);
    expect(
      (await firstCmd.command("task_list", { board: board.board })).map((task) => task.task),
    ).toEqual([createdTask.task]);
    expect(await secondCmd.command("board_list", { archived: false })).toEqual([]);
    expect(await secondCmd.command("task_list", {})).toEqual([]);

    await firstCmd.command("vault_set", {
      kind: "secret",
      name: "api_key",
      label: "API key",
      hint: "For staging",
      value: "secret-1",
    });

    // Holding vault_list on first must not block second's vault_list.
    first.space.holdVaultList();
    let firstListResolved = false;
    const heldFirstList = firstCmd.command("vault_list", { chat: "h1" }).then((result) => {
      firstListResolved = true;
      return result;
    });

    const secondVault = await secondCmd.command("vault_list", { chat: "h1" });
    expect(secondVault.entries).toEqual([]);
    expect(firstListResolved).toBe(false);

    first.space.releaseVaultList();
    const firstVault = await heldFirstList;
    expect(firstVault.entries.map((entry) => entry.name)).toEqual(["api_key"]);
  });

  it("isolates gates so holds on one Space never block another", async () => {
    const first = createFakeSpace();
    const second = createFakeSpace();
    const firstCmd = first.createCommands();
    const secondCmd = second.createCommands();

    first.space.holdLists();
    let firstResolved = false;
    const heldList = firstCmd.command("bot_list").then((bots) => {
      firstResolved = true;
      return bots;
    });

    const secondBots = await secondCmd.command("bot_list");
    expect(secondBots).toHaveLength(1);
    expect(firstResolved).toBe(false);

    first.space.releaseLists();
    expect(await heldList).toHaveLength(1);
  });

  it("isolates FakeCommands streams, current pointers, and ephemeral notices", async () => {
    const first = createFakeSpace();
    const second = createFakeSpace();
    const singletonCmd = new FakeCommands();
    const firstCmd = new first.FakeCommands();
    const secondCmd = new second.FakeCommands();

    expect(FakeCommands.current).toBe(singletonCmd);
    expect(first.FakeCommands.current).toBe(firstCmd);
    expect(second.FakeCommands.current).toBe(secondCmd);

    const firstEvents: RecordEvent[] = [];
    const secondEvents: RecordEvent[] = [];
    const firstComputers: string[] = [];
    const secondComputers: string[] = [];
    const firstPreviews: string[] = [];
    const secondPreviews: string[] = [];

    firstCmd.onComputerChanged = (id) => firstComputers.push(id);
    secondCmd.onComputerChanged = (id) => secondComputers.push(id);
    firstCmd.onWindowPreviewsChanged = (run) => firstPreviews.push(run);
    secondCmd.onWindowPreviewsChanged = (run) => secondPreviews.push(run);

    await firstCmd.subscribe({ onEvent: (event) => firstEvents.push(event) });
    await secondCmd.subscribe({ onEvent: (event) => secondEvents.push(event) });

    first.emit("neha.bot.renamed", { bot: "b1", name: "Nova" });
    first.emitComputerChanged("p1");
    first.emitWindowPreviewsChanged("r1", []);

    expect(firstEvents).toHaveLength(1);
    expect(secondEvents).toEqual([]);
    expect(firstComputers).toEqual(["p1"]);
    expect(secondComputers).toEqual([]);
    expect(firstPreviews).toEqual(["r1"]);
    expect(secondPreviews).toEqual([]);

    // Resetting first clears only first's current pointer and handlers.
    first.reset();
    expect(first.FakeCommands.current).toBeNull();
    expect(second.FakeCommands.current).toBe(secondCmd);
    expect(FakeCommands.current).toBe(singletonCmd);
  });

  it("isolates serveFiles and stubApi against the provided FakeSpace", async () => {
    const first = createFakeSpace();
    const second = createFakeSpace();
    first.space.fileContents.f1 = "<p>first</p>";
    second.space.fileContents.f1 = "<p>second</p>";
    first.space.account.display_name = "Grace";

    const spyFirst = first.serveFiles();
    const firstRes = await fetch(spaceEndpoints.filesById("f1"));
    expect(await firstRes.text()).toBe("<p>first</p>");
    spyFirst.mockRestore();

    const spySecond = serveFiles(second.space);
    const secondRes = await fetch(spaceEndpoints.filesById("f1"));
    expect(await secondRes.text()).toBe("<p>second</p>");
    spySecond.mockRestore();

    const active = first.createCommands();
    stubApi({ space: first.space });
    expect((await api.me()).display_name).toBe("Grace");
    // stubApi must not clobber the instance's active FakeCommands.current pointer.
    expect(first.FakeCommands.current).toBe(active);
  });

  it("counts muted waits in digest_snapshot while attention_list hides them", async () => {
    const fake = createFakeSpace();
    const commands = fake.createCommands();
    fake.space.attentionSummons = [
      {
        summon: "s1",
        message: "m1",
        conversation: "h1",
        conversation_kind: "chat",
        thread: null,
        bot: "b1",
        run: "r1",
        kind: "decision",
        reason: "Pick a rollout",
        users: [],
        tasks: [],
        waiting_on: "u1",
        created_at: "2026-01-01T09:00:00.000Z",
        seq: "1",
      },
    ];
    fake.space.storedNotificationMutes = [{ scope: { kind: "space" }, muted: true }];

    const listed = await commands.command("attention_list");
    expect(listed.waiting_requests).toBeUndefined();
    const digest = await commands.command("digest_snapshot", {});
    expect(digest.waiting).toBe(1);
  });
});

describe("fakeSpace mcp_disconnect ownership", () => {
  it("refuses disconnecting another member's personal server", async () => {
    const fake = createFakeSpace();
    fake.space.account = {
      ...fake.space.account,
      id: "u2",
      display_name: "Eve",
      is_admin: false,
      role: "member",
    };
    fake.space.servers = [
      {
        server: "p1",
        name: "Private",
        url: "https://mcp.example.com/private",
        scope: "user",
        user: "u1",
        by: "u1",
        by_name: "Ada",
        connected: true,
        credential: "user",
      },
    ];
    const commands = fake.createCommands();

    await expect(commands.command("mcp_disconnect", { server: "p1" })).rejects.toMatchObject({
      code: "forbidden",
    });
    expect(fake.space.servers[0]).toMatchObject({ connected: true, credential: "user" });

    fake.space.account = { ...fake.space.account, id: "u1", is_admin: true, role: "owner" };
    await commands.command("mcp_disconnect", { server: "p1" });
    expect(fake.space.servers[0]).toMatchObject({
      connected: false,
      credential: "none",
      reason: "auth_required",
    });
  });
});

describe("fakeSpace Bot MCP credentials", () => {
  it("clears a Bot credential when its server is disabled and keeps it cleared on re-enable", async () => {
    const fake = createFakeSpace();
    const commands = fake.createCommands();
    const bot = fake.space.otherBot.id;
    await commands.command("bot_mcp_enable", { bot, server: "s1" });
    await commands.command("bot_mcp_credential_set", {
      bot,
      server: "s1",
      credential: "bot-token",
    });
    expect(fake.space.otherBot.mcp_bot_credentials).toEqual(["s1"]);

    await commands.command("bot_mcp_disable", { bot, server: "s1" });
    expect(fake.space.otherBot.mcps).not.toContain("s1");
    expect(fake.space.otherBot.mcp_bot_credentials ?? []).not.toContain("s1");
    const disabled = await commands.command("bot_show", { bot });
    expect(disabled.bot.mcp_bot_credentials ?? []).toEqual([]);

    await commands.command("bot_mcp_enable", { bot, server: "s1" });
    expect(fake.space.otherBot.mcps).toContain("s1");
    const enabled = await commands.command("bot_show", { bot });
    expect(enabled.bot.mcp_bot_credentials ?? []).not.toContain("s1");
  });
});
