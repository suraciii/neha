import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Approval, FileSummary, Group, Message, ThreadSummary } from "@/shared/api";
import { api } from "@/shared/api";
import { pageOf, space } from "@/test/fakeSpace";
import {
  button,
  desktop,
  drain,
  element,
  mobile,
  openChat,
  record,
  renderApp,
  rosterRow,
  setViewWidth,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function groupFixture(): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "user", id: "u3" }, role: "read" },
      { member: { kind: "bot", id: "b1" }, added_by: "u1", role: "post", subscription: "mentions" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post", subscription: "mentions" },
    ],
    status: "idle",
    active_runs: [],
  };
}

function groupMessage(
  id: string,
  text: string,
  author: "user" | "bot",
  member: string,
  at = "2026-01-01T09:00:00.000Z",
): Message {
  return {
    id,
    chat: "g1",
    author: { kind: author, id: member },
    acting: author === "bot" ? "u1" : null,
    text,
    at,
    seq: id,
    run: null,
    runs: [],
    mentions: [],
    all_bots: false,
    file: null,
  };
}

async function openGroup(messages: Message[] = [], group = groupFixture()): Promise<View> {
  space.extraBots = [
    space.otherBot,
    ...space.extraBots.filter((bot) => bot.id !== space.otherBot.id),
  ];
  space.groups = [group];
  space.groupMessages = messages;
  const view = await openChat();
  flush(() => fireEvent.click(rosterRow(view, "Launch")));
  await waitFor(() => expect(element(view, ".chat__name--group").textContent).toContain("Launch"));
  await waitFor(() => expect(view.container.querySelector(".chat__loading")).toBeNull());
  await drain();
  return view;
}

function rowState(view: View): string {
  return rosterRow(view, "Launch").querySelector(".roster__state")?.textContent ?? "";
}

describe("App Groups", () => {
  it("opens a Users-only Group even when the Space lists no Bots", async () => {
    space.chats = [];
    space.extraBots = [];
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector(".roster__new-group")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".roster__new-group")));
    const sheet = view.container.querySelector<HTMLElement>(".group-sheet");
    if (!sheet) throw new Error("no New Group sheet");
    flush(() =>
      fireEvent.input(sheet.querySelector<HTMLInputElement>("input[type=text]")!, {
        target: { value: "People" },
      }),
    );
    fireEvent.submit(sheet.querySelector<HTMLFormElement>("form")!);
    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("People"),
    );
    expect(space.groupCreates).toEqual([{ name: "People", users: [], bots: [], public: false }]);
  });

  it("creates a Group from the sheet and opens it", async () => {
    const view = await openChat();
    flush(() => fireEvent.click(element(view, ".roster__new-group")));
    const sheet = view.container.querySelector<HTMLElement>(".group-sheet");
    if (!sheet) throw new Error("no New Group sheet");
    expect(sheet.getAttribute("role")).toBe("dialog");
    expect(sheet.getAttribute("aria-modal")).toBe("true");

    flush(() =>
      fireEvent.input(sheet.querySelector<HTMLInputElement>("input[type=text]")!, {
        target: { value: "Launch crew" },
      }),
    );
    const choices = [...sheet.querySelectorAll<HTMLLabelElement>(".group-sheet__choice")];
    const scout = choices.find((choice) => choice.textContent?.includes("Scout"));
    const grace = choices.find((choice) => choice.textContent?.includes("Grace"));
    const publicChoice = choices.find((choice) =>
      choice.textContent?.includes("Public to Everyone"),
    );
    if (!scout || !grace || !publicChoice) {
      throw new Error("the member picker does not offer Scout, Grace, and Public to Everyone");
    }
    flush(() => fireEvent.click(scout.querySelector("input")!));
    flush(() => fireEvent.click(grace.querySelector("input")!));
    flush(() => fireEvent.click(publicChoice.querySelector("input")!));
    fireEvent.submit(sheet.querySelector<HTMLFormElement>("form")!);

    await waitFor(() =>
      expect(element(view, ".chat__name--group").textContent).toContain("Launch crew"),
    );
    expect(space.groupCreates).toEqual([
      { name: "Launch crew", users: ["u2"], bots: ["b1"], public: true },
    ]);
    expect(rosterRow(view, "Launch crew").textContent).toContain("Public");
    await waitFor(() => expect(view.container.querySelector(".group-sheet")).toBeNull());
  });

  it("sends resolved all-Bots addresses and carries every queued Run", async () => {
    const view = await openGroup();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    expect(view.container.querySelector("input[type=file]")).toBeTruthy();

    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    expect(element(view, ".mention")).toBeTruthy();
    flush(() => fireEvent.click(button(view, "All Bots")));
    flush(() => fireEvent.input(input, { target: { value: "@all research" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));

    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({
      chat: "g1",
      text: "@all research",
      all_bots: true,
    });
    await waitFor(() => expect(element(view, ".chat__state").textContent).toContain("Working"));
    expect(Object.keys(space.runs)).toHaveLength(2);
    expect(view.container.querySelector(".composer__attach")?.getAttribute("aria-label")).toBe(
      "Attach a file",
    );
    expect(view.container.querySelector(".composer__mention")?.getAttribute("aria-label")).toBe(
      "Mention a User or Bot",
    );
  });

  it("keeps following a Group Run when a new Message has one target", async () => {
    const started = groupMessage("m1", "first", "user", "u1");
    started.runs = ["r7"];
    started.run = "r7";
    const group: Group = {
      ...groupFixture(),
      status: "working",
      active_runs: [{ run: "r7", bot: "b1", status: "running" }],
    };
    const view = await openGroup([started], group);
    space.runs.r7 = { status: "running", position: 1 };
    space.statuses.g1 = "working";
    space.activeRuns.g1 = "r7";
    record("neha.run.started", { chat: "g1", run: "r7", bot: "b1" });
    await waitFor(() => expect(element(view, ".activity__bot").textContent).toContain("Scout"));

    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const quill = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>(".mention__row"),
    ).find((row) => row.textContent?.includes("Quill"));
    expect(quill).toBeTruthy();
    flush(() => fireEvent.click(quill as HTMLButtonElement));
    flush(() => fireEvent.input(input, { target: { value: "@Quill more" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    const newRun = Object.keys(space.runs).find((run) => run !== "r7");
    expect(newRun).toBeTruthy();
    record("neha.run.started", { chat: "g1", run: newRun, bot: "b2" });
    await drain();
    // One target in a Group does not take the page away from the Run it was
    // already following.
    expect(element(view, ".activity__bot").textContent).toContain("Scout");
    expect(element(view, ".chat__state").textContent).toContain("Working");
  });

  it("uploads a Group File and sends it with the Message", async () => {
    const file: FileSummary = {
      id: "f-group",
      chat: "g1",
      name: "brief.txt",
      media_type: "text/plain",
      size: 4,
      sha256: "0".repeat(64),
      author: { kind: "user", id: "u1" },
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
    };
    const upload = vi.spyOn(api, "uploadFile").mockResolvedValue(file);
    const view = await openGroup();
    const picked = new File(["brief"], "brief.txt", { type: "text/plain" });
    flush(() =>
      fireEvent.change(element<HTMLInputElement>(view, "input[type=file]"), {
        target: { files: [picked] },
      }),
    );
    await waitFor(() => expect(element(view, ".attachment__name").textContent).toBe("brief.txt"));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(upload).toHaveBeenCalledWith("g1", picked, "brief.txt", "text/plain");
    expect(space.sent[0]).toEqual({ chat: "g1", text: "", file: "f-group" });
  });

  it("confirms before the Group Owner deletes the Group", async () => {
    const view = await openGroup();
    flush(() => fireEvent.click(element(view, ".chat__group-action--danger")));
    const dialog = element<HTMLElement>(view, ".group-action");
    expect(dialog.textContent).toContain("Delete Launch?");
    expect(space.groupDeletes).toEqual([]);
    flush(() => fireEvent.click(dialog.querySelector<HTMLButtonElement>(".btn--danger")!));
    await waitFor(() => expect(space.groupDeletes).toEqual(["g1"]));
    await waitFor(() => expect(view.container.querySelector(".chat__name--group")).toBeNull());
    expect(view.container.querySelector(".select-chat")).toBeTruthy();
  });

  it("removes a deleted Group and returns an open reader to the list", async () => {
    const view = await openGroup([groupMessage("gm1", "keep no empty row", "bot", "b1")]);
    record("neha.group.deleted", { group: "g1", deleted_by: "u1", members: ["u1"] });
    await waitFor(() => expect(view.container.querySelector(".chat__name--group")).toBeNull());
    expect(view.container.querySelector(".select-chat")).toBeTruthy();
    expect(view.container.querySelector(".roster__row--group")).toBeNull();
  });

  it("keeps a silent RunFinished reply null out of the stream and unread state", async () => {
    const view = await openGroup();
    record("neha.run.started", { chat: "g1", run: "r-silent", bot: "b1" });
    record("neha.run.finished", {
      run: "r-silent",
      status: "succeeded",
      reply: null,
      usage: null,
      error: null,
    });
    record("neha.group.state_changed", { group: "g1", status: "idle" });
    await waitFor(() => expect(rowState(view)).toBe(""));
    expect(view.container.querySelector(".chat__bubble")).toBeNull();
    expect(view.container.querySelector(".chat__author")).toBeNull();
  });

  it("names each real author and routes a Reply to the Bot Message", async () => {
    const view = await openGroup([
      groupMessage("gm1", "I will review it.", "user", "u3"),
      groupMessage("gm2", "Send it over.", "bot", "b2", "2026-01-01T09:01:00.000Z"),
      groupMessage("gm3", "On it.", "user", "u1", "2026-01-01T09:02:00.000Z"),
    ]);
    expect(
      [...view.container.querySelectorAll(".chat__author")].map((node) => node.textContent),
    ).toEqual(["Linus", "Quill", "Ada"]);
    expect(element(view, '[data-message="gm1"] .chat__bubble').className).toContain(
      "chat__bubble--bot",
    );
    expect(element(view, '[data-message="gm3"] .chat__bubble').className).toContain(
      "chat__bubble--user",
    );

    flush(() => fireEvent.click(element(view, '[data-message="gm2"] .chat__reply')));
    expect(element(view, ".composer__reply").textContent).toContain("Reply to Quill");
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "Follow up" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({ chat: "g1", text: "Follow up", reply_to: "gm2" });
  });

  it("renders a handoff as a marker on its ordinary Group Message", async () => {
    space.extraBots = [space.thirdBot];
    const message: Message = {
      ...groupMessage("gm-handoff", "Review the draft.", "bot", "b2"),
      handoff: {
        root: "root-1",
        hop: 2,
        path: ["b1", "b2", "b3"],
        command: "command-1",
      },
    };
    const view = await openGroup([message]);
    const marker = element(view, '[data-message="gm-handoff"] .chat__handoff');
    expect(marker.textContent).toContain("Quill to Sage");
    expect(marker.textContent).toContain("Hop 2");
    expect(marker.textContent).toContain("Scout / Quill / Sage");
    expect(element(view, '[data-message="gm-handoff"] .chat__bubble').textContent).toContain(
      "Review the draft.",
    );
    expect(element(view, '[data-message="gm-handoff"] .chat__author').textContent).toBe("Quill");
    expect(view.container.querySelectorAll(".chat__turn")).toHaveLength(1);
  });

  it("keeps a live handoff projection on the Message it names", async () => {
    const view = await openGroup();
    record(
      "neha.message.added",
      {
        chat: "g1",
        message: "gm-live-handoff",
        text: "Take it from here.",
        file: null,
        run: null,
        runs: ["r-live"],
        mentions: ["b2"],
        all_bots: false,
        reply_to: null,
        handoff: {
          root: "root-1",
          hop: 1,
          path: ["b1", "b2"],
          command: "command-1",
        },
      },
      { kind: "bot", id: "b1" },
    );
    await waitFor(() =>
      expect(
        element(view, '[data-message="gm-live-handoff"] .chat__handoff').textContent,
      ).toContain("Scout to Quill"),
    );
    expect(element(view, '[data-message="gm-live-handoff"] .chat__handoff').textContent).toContain(
      "Hop 1",
    );
  });

  it("marks a deleted Bot in Group authors and handoff chains", async () => {
    const message: Message = {
      ...groupMessage("gm-deleted-bot", "Pass it on.", "bot", "b1"),
      handoff: {
        root: "root-1",
        hop: 1,
        path: ["b1", "b2"],
        command: "command-1",
      },
    };
    const view = await openGroup([message]);
    const group = space.groups[0];
    if (!group) throw new Error("no Group fixture");
    group.members = group.members.filter(
      (member) => member.member.kind !== "bot" || member.member.id !== "b1",
    );
    group.deleted_bots = [{ bot: "b1", name: "Scout" }];
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    record("neha.group.member_removed", {
      group: "g1",
      member: { kind: "bot", id: "b1" },
      removed_by: "u1",
    });
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: ["g1"] });
    await waitFor(() =>
      expect(element(view, '[data-message="gm-deleted-bot"] .chat__author').textContent).toBe(
        "Scout (deleted)",
      ),
    );
    expect(element(view, '[data-message="gm-deleted-bot"] .chat__handoff').textContent).toContain(
      "Scout (deleted) to Quill",
    );
    expect(element(view, '[data-message="gm-deleted-bot"] .chat__bubble').textContent).toContain(
      "Pass it on.",
    );
  });

  it("refreshes a Group Page Card when its Bot is deleted", async () => {
    const page = pageOf({ id: "pg-group", chat: "g1" });
    space.pages = [page];
    const message: Message = {
      ...groupMessage("gm-page", "The report is ready.", "bot", "b1"),
      card: { kind: "page", input: { page: page.id, version: 1 } },
    };
    const view = await openGroup([message]);
    await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
    const reads = space.pageShows.length;
    space.pages = [];
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: ["g1"] });
    await waitFor(() => expect(element(view, ".page-card--private")).toBeTruthy());
    expect(space.pageShows.length).toBeGreaterThan(reads);
    expect(element(view, ".page-card--private").textContent).toContain("Private");
  });

  it("closes an open Page viewer when its Bot is deleted", async () => {
    const page = pageOf({ id: "pg-open", chat: "g1" });
    space.pages = [page];
    const message: Message = {
      ...groupMessage("gm-open-page", "Open the report.", "bot", "b1"),
      card: { kind: "page", input: { page: page.id, version: 1 } },
    };
    const view = await openGroup([message]);
    await waitFor(() => expect(element(view, "button.page-card")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "button.page-card")));
    await waitFor(() => expect(element(view, ".page-viewer__frame")).toBeTruthy());
    space.pages = [];
    space.chats = space.chats.filter((chat) => chat.bot !== "b1");
    record("neha.bot.deleted", { bot: "b1", deleted_by: "u1", groups: ["g1"] });
    await waitFor(() => expect(view.container.querySelector(".page-viewer")).toBeNull());
  });

  it("sends User mentions as ids without starting a Bot", async () => {
    const view = await openGroup();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const linus = [...view.container.querySelectorAll<HTMLButtonElement>(".mention__row")].find(
      (row) => row.textContent?.includes("Linus"),
    );
    if (!linus) throw new Error("no Linus mention");
    flush(() => fireEvent.click(linus));
    flush(() => fireEvent.input(input, { target: { value: "@Linus please review" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({
      chat: "g1",
      text: "@Linus please review",
      mentions: ["u3"],
    });
    expect(Object.keys(space.runs)).toHaveLength(0);
  });

  it("drops a selected mention when its text is removed", async () => {
    const view = await openGroup();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const scout = [...view.container.querySelectorAll<HTMLButtonElement>(".mention__row")].find(
      (row) => row.textContent?.includes("Scout"),
    );
    if (!scout) throw new Error("no Scout mention");
    flush(() => fireEvent.click(scout));
    flush(() => fireEvent.input(input, { target: { value: "work" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(space.sent).toHaveLength(1));
    expect(space.sent[0]).toEqual({ chat: "g1", text: "work" });
  });

  it("manages Group members from the header sheet", async () => {
    const view = await openGroup();
    const trigger = element<HTMLButtonElement>(view, ".chat__name--group");
    trigger.focus();
    flush(() => fireEvent.click(trigger));
    const sheet = view.container.querySelector<HTMLElement>(".group-sheet");
    if (!sheet) throw new Error("no Group members sheet");
    const users = sheet.querySelector("#group-members-users")?.closest(".group-members__section");
    if (!users) throw new Error("no User members section");
    flush(() =>
      fireEvent.change(
        users.querySelector<HTMLSelectElement>('select[aria-label="Choose a User"]')!,
        {
          target: { value: "u2" },
        },
      ),
    );
    const addUser = [...users.querySelectorAll<HTMLButtonElement>("button")].find(
      (known) => known.textContent === "Add",
    );
    if (!addUser) throw new Error("no Add User control");
    flush(() => fireEvent.click(addUser));
    await waitFor(() => expect(space.groupMemberAdds).toHaveLength(1));
    expect(space.groupMemberAdds[0]).toEqual({ group: "g1", member: { kind: "user", id: "u2" } });

    await waitFor(() => expect(sheet.querySelectorAll(".group-members__row")).toHaveLength(5));
    await waitFor(() =>
      expect(
        sheet.querySelector<HTMLButtonElement>('button[aria-label="Revoke Quill"]')?.disabled,
      ).toBe(false),
    );
    const revokeQuill = sheet.querySelector<HTMLButtonElement>(
      'button[aria-label="Revoke Quill"]',
    )!;
    flush(() => fireEvent.click(revokeQuill));
    await waitFor(() => expect(space.groupGrantRevokes).toHaveLength(1));
    expect(space.groupGrantRevokes[0]).toEqual({
      group: "g1",
      principal: { kind: "bot", id: "b2" },
    });
    const close = sheet.querySelector<HTMLButtonElement>(
      'button[aria-label="Close Group members"]',
    );
    if (!close) throw new Error("no close Group members control");
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("renders member roles and keeps Bot and Everyone grants within their roles", async () => {
    const view = await openGroup([], { ...groupFixture(), everyone: "post" });
    flush(() => fireEvent.click(element(view, ".chat__name--group")));
    const sheet = view.container.querySelector<HTMLElement>(".group-sheet");
    if (!sheet) throw new Error("no Group members sheet");
    const row = (name: string) =>
      [...sheet.querySelectorAll<HTMLElement>(".group-members__row")].find((known) =>
        known.textContent?.includes(name),
      );

    expect(row("Ada")?.textContent).toContain("Manage");
    const linus = row("Linus")?.querySelector<HTMLSelectElement>("select");
    expect(linus?.value).toBe("read");
    expect(row("Scout")?.textContent).toContain("Post");
    expect(row("Scout")?.textContent).not.toContain("Manage");
    const scoutSubscription = row("Scout")?.querySelector<HTMLSelectElement>("select");
    expect(scoutSubscription?.value).toBe("mentions");
    expect([...(scoutSubscription?.options ?? [])].map((option) => option.value)).toEqual([
      "mentions",
      "new_threads",
    ]);
    const everyone = row("Everyone")?.querySelector<HTMLSelectElement>("select");
    expect(everyone?.value).toBe("post");
    expect([...(everyone?.options ?? [])].map((option) => option.value)).toEqual(["read", "post"]);

    if (!linus) throw new Error("no Linus role control");
    flush(() => fireEvent.change(linus, { target: { value: "manage" } }));
    await waitFor(() => expect(space.groupGrants).toHaveLength(1));
    expect(space.groupGrants[0]).toEqual({
      group: "g1",
      principal: { kind: "user", id: "u3" },
      role: "manage",
    });
    await waitFor(() =>
      expect(row("Linus")?.querySelector<HTMLSelectElement>("select")?.value).toBe("manage"),
    );
  });

  it("lists Group Threads with their preview, replies, status, and participants", async () => {
    const threads: ThreadSummary[] = [
      {
        thread: {
          id: "t1",
          chat: "g1",
          author: { kind: "user", id: "u3" },
          preview: "Kickoff notes",
          created: "2026-01-01T09:00:00.000Z",
          created_seq: "1",
          reply_count: 3,
          participants: [
            { kind: "user", id: "u3" },
            { kind: "bot", id: "b1" },
          ],
          last_activity: "2026-01-01T09:05:00.000Z",
          last_activity_seq: "4",
        },
        status: "working",
      },
    ];
    space.groupThreads = threads;
    const view = await openGroup();
    flush(() => fireEvent.click(element(view, ".chat__name--group")));
    const members = element<HTMLElement>(view, ".group-sheet");
    const threadsButton = [...members.querySelectorAll<HTMLButtonElement>(".dialog__head .btn")][0];
    if (!threadsButton) throw new Error("no Group threads control");
    flush(() => fireEvent.click(threadsButton));
    const sheet = view.container.querySelector<HTMLElement>(".group-threads");
    if (!sheet) throw new Error("no Group threads sheet");

    await waitFor(() => expect(sheet.textContent).toContain("Kickoff notes"));
    expect(space.frames).toContainEqual({ name: "group_threads_list", args: { group: "g1" } });
    expect(sheet.textContent).toContain("3 replies");
    expect(sheet.textContent).toContain("Working");
    expect(sheet.textContent).toContain("2 participants");
  });

  it("opens a Thread and reads its replies without flattening the Group stream", async () => {
    const root = groupMessage("t1", "Kickoff notes", "user", "u3");
    const reply: Message = {
      ...groupMessage("r1", "Thread reply", "bot", "b1"),
      thread_id: "t1",
    };
    space.groupMessages = [root, reply];
    space.groupThreads = [
      {
        thread: {
          id: "t1",
          chat: "g1",
          author: { kind: "user", id: "u3" },
          preview: "Kickoff notes",
          created: "2026-01-01T09:00:00.000Z",
          created_seq: "1",
          reply_count: 1,
          participants: [{ kind: "user", id: "u3" }],
          last_activity: "2026-01-01T09:05:00.000Z",
          last_activity_seq: "2",
        },
        status: "idle",
      },
    ];
    const view = await openGroup([root, reply]);
    expect(element(view, ".chat__stream").textContent).not.toContain("Thread reply");
    flush(() => fireEvent.click(element(view, ".chat__name--group")));
    const members = element<HTMLElement>(view, ".group-sheet");
    const threadsButton = [...members.querySelectorAll<HTMLButtonElement>(".dialog__head .btn")][0];
    if (!threadsButton) throw new Error("no Group threads control");
    flush(() => fireEvent.click(threadsButton));
    await waitFor(() => expect(view.container.querySelector(".group-threads")).toBeTruthy());
    const sheet = element<HTMLElement>(view, ".group-threads");
    await waitFor(() => expect(sheet.textContent).toContain("Kickoff notes"));
    const row = sheet.querySelector<HTMLButtonElement>(".group-threads__row");
    if (!row) throw new Error("no Thread row");
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(sheet.textContent).toContain("Thread reply"));
    expect(space.frames).toContainEqual({
      name: "conversation_read",
      args: { conversation: "g1", thread: "t1" },
    });
  });

  it("offers no Leave in a public Group", async () => {
    const group: Group = {
      ...groupFixture(),
      owner: "u3",
      everyone: "read",
      members: [
        { member: { kind: "user", id: "u3" }, role: "manage" },
        { member: { kind: "user", id: "u1" }, role: "read" },
      ],
    };
    const view = await openGroup([], group);
    expect(view.container.querySelector(".chat__group-action")).toBeNull();
  });

  it("keeps Thread composers out of a Read-only Group and shows them in an empty one", async () => {
    const readOnly: Group = {
      ...groupFixture(),
      owner: "u3",
      members: [
        { member: { kind: "user", id: "u3" }, role: "manage" },
        { member: { kind: "user", id: "u1" }, role: "read" },
      ],
    };
    const readView = await openGroup([], readOnly);
    flush(() => fireEvent.click(element(readView, ".chat__name--group")));
    const readMembers = element<HTMLElement>(readView, ".group-sheet");
    const readThreads = [
      ...readMembers.querySelectorAll<HTMLButtonElement>(".dialog__head .btn"),
    ][0];
    if (!readThreads) throw new Error("no Group threads control");
    flush(() => fireEvent.click(readThreads));
    await waitFor(() => expect(readView.container.querySelector(".group-threads")).toBeTruthy());
    expect(readView.container.querySelector(".group-threads__composer")).toBeNull();

    const writeView = await openGroup([], groupFixture());
    flush(() => fireEvent.click(element(writeView, ".chat__name--group")));
    const writeMembers = element<HTMLElement>(writeView, ".group-sheet");
    const writeThreads = [
      ...writeMembers.querySelectorAll<HTMLButtonElement>(".dialog__head .btn"),
    ][0];
    if (!writeThreads) throw new Error("no Group threads control");
    flush(() => fireEvent.click(writeThreads));
    await waitFor(() => expect(writeView.container.querySelector(".group-threads")).toBeTruthy());
    expect(writeView.container.querySelector(".group-threads__composer")).toBeTruthy();
  });

  it("closes the Group members sheet before the Chat on a phone Back", async () => {
    const view = await openGroup();
    mobile();
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeTruthy());
    const trigger = element<HTMLButtonElement>(view, ".chat__name--group");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(view.container.querySelector(".group-sheet")).toBeTruthy());
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "members" });

    history.back();
    await waitFor(() => expect(view.container.querySelector(".group-sheet")).toBeNull());
    expect(element(view, ".chat__name--group").textContent).toContain("Launch");
    expect(history.state?.chat).toBe("g1");
  });

  it("closes the Group members sheet from its own control on a phone", async () => {
    const view = await openGroup();
    mobile();
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".chat__name--group")));
    await waitFor(() => expect(view.container.querySelector(".group-sheet")).toBeTruthy());

    flush(() =>
      fireEvent.click(element(view, '.group-sheet button[aria-label="Close Group members"]')),
    );
    await waitFor(() => expect(view.container.querySelector(".group-sheet")).toBeNull());
    expect(element(view, ".chat__name--group").textContent).toContain("Launch");
    expect(history.state?.chat).toBe("g1");
  });

  it("navigates from a spectator Approval to the Acting User's card", async () => {
    space.groups = [{ ...groupFixture(), status: "waiting" }];
    space.groupApprovals = [
      {
        approval: "a-1-other",
        conversation: "g1",
        bot: "b1",
        tool: "shell",
        cautions: [],
        waiting_on: "u2",
        decided: null,
        can_answer: false,
      },
      {
        approval: "a-2-mine",
        run: "r1",
        bot: "b2",
        chat: "g1",
        action: "act1",
        step: 1,
        tool: "write_file",
        summary: "write notes",
        reason: "rule",
        rule: null,
        acting: "u1",
      },
    ];
    const view = await openGroup([], { ...groupFixture(), status: "waiting" });
    expect(element(view, ".approval--group")).toBeTruthy();
    flush(() => fireEvent.click(button(view, "Next approval")));
    await waitFor(() => expect(button(view, "Allow once")).toBeTruthy());
  });

  it("keeps the Chat Computer panel out of a wide Group", async () => {
    desktop();
    flush(() => setViewWidth(1280));
    const view = await openGroup();
    expect(view.container.querySelector(".computer")).toBeNull();
  });

  it("shows a spectator a read-only Group Approval with no private action details", async () => {
    space.groups = [{ ...groupFixture(), status: "waiting" }];
    space.groupApprovals = [
      {
        approval: "a1",
        conversation: "g1",
        bot: "b1",
        tool: "shell",
        cautions: ["shares_data"],
        waiting_on: "u2",
        decided: null,
        can_answer: false,
      },
    ];
    const view = await openGroup([], { ...groupFixture(), status: "waiting" });
    const card = element(view, ".approval--group");
    expect(card.textContent).toContain("Scout");
    expect(card.textContent).toContain("shell");
    expect(card.textContent).toContain("Waiting for Grace");
    expect(card.textContent).toContain("shares your data");
    expect(card.querySelector(".approval__actions")).toBeNull();
    expect(card.textContent).not.toContain("Always allow");
    expect(element(view, ".chat__attention").textContent).toContain("Waiting for Grace");
    expect(rowState(view)).toBe("Waiting for Grace");
  });

  it("lets the Acting User answer once and never offers Always allow", async () => {
    space.groups = [{ ...groupFixture(), status: "waiting" }];
    const approval: Approval = {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "g1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf secret",
      reason: "rule",
      rule: "rule1",
      lasting_scope: { shell: { prefix: "printf" } },
      acting: "u1",
    };
    space.groupApprovals = [approval];
    const view = await openGroup([], { ...groupFixture(), status: "waiting" });
    expect(element(view, ".chat__attention").textContent).toContain("Waiting for you");
    expect(rowState(view)).toBe("Waiting for you");
    expect(view.container.querySelector(".approval__actions")).toBeTruthy();
    expect(view.container.textContent).not.toContain("Always allow");
    fireEvent.click(button(view, "Allow once"));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a1", allow: true, lasting: false });
  });

  it("keeps Waiting over Working over Unread and prefers the viewer's wait", async () => {
    space.groups = [{ ...groupFixture(), status: "working" }];
    const view = await openChat();
    expect(rowState(view)).toBe("Working");

    record("neha.message.added", {
      chat: "g1",
      message: "gm9",
      text: "A Bot answered",
      run: null,
      runs: [],
      mentions: [],
      all_bots: false,
    });
    await waitFor(() => expect(rowState(view)).toBe("Working"));
    record("neha.approval.requested", {
      approval: "a-other",
      conversation: "g1",
      bot: "b1",
      tool: "shell",
      cautions: [],
      waiting_on: "u2",
      decided: null,
      can_answer: false,
    });
    await waitFor(() => expect(rowState(view)).toBe("Waiting for Grace"));

    record("neha.approval.requested", {
      approval: "a-mine",
      run: "r9",
      bot: "b2",
      chat: "g1",
      acting: "u1",
      action: "act9",
      step: 1,
      call: "c9",
      tool: "write_file",
      arguments: { path: "notes.txt" },
      summary: "write_file: notes.txt",
      reason: "rule",
      rule: null,
    });
    await waitFor(() => expect(rowState(view)).toBe("Waiting for you"));
  });

  it("marks another User's Group Message unread but not the viewer's own", async () => {
    space.groups = [groupFixture()];
    const view = await openChat();
    record(
      "neha.message.added",
      { chat: "g1", message: "gm-user", text: "Grace said this", run: null, runs: [] },
      { kind: "user", id: "u3" },
    );
    await waitFor(() => expect(rowState(view)).toContain("Unread"));
    flush(() => fireEvent.click(rosterRow(view, "Launch")));
    await drain();
    record(
      "neha.message.added",
      { chat: "g1", message: "gm-mine", text: "I said this", run: null, runs: [] },
      { kind: "user", id: "u1" },
    );
    await drain();
    expect(rowState(view)).not.toBe("Unread");
  });

  it("refreshes authoritative Group status and approvals on a state change", async () => {
    space.groups = [{ ...groupFixture(), status: "waiting" }];
    space.groupApprovals = [
      {
        approval: "a-cancelled",
        conversation: "g1",
        bot: "b1",
        tool: "shell",
        cautions: [],
        waiting_on: "u2",
        decided: null,
        can_answer: false,
      },
    ];
    const view = await openChat();
    expect(rowState(view)).toContain("Waiting");
    space.groups = [groupFixture()];
    space.groupApprovals = [];
    record("neha.group.state_changed", { group: "g1" });
    await waitFor(() => expect(rowState(view)).not.toContain("Waiting"));
  });

  it("shows one activity row per Run in a multi-Bot Group", async () => {
    const view = await openGroup();
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    flush(() => fireEvent.click(button(view, "All Bots")));
    flush(() => fireEvent.input(input, { target: { value: "@all work" } }));
    fireEvent.submit(element<HTMLFormElement>(view, ".composer"));
    await waitFor(() => expect(Object.keys(space.runs)).toHaveLength(2));
    const runs = Object.keys(space.runs);
    space.groups = [
      {
        ...groupFixture(),
        status: "working",
        active_runs: runs.map((run, index) => ({
          run,
          bot: index === 0 ? "b1" : "b2",
          status: "running",
          position: 1,
        })),
      },
    ];
    for (const [index, run] of runs.entries()) {
      record("neha.run.started", { chat: "g1", run, bot: index === 0 ? "b1" : "b2" });
      record("neha.action.started", {
        run,
        step: 1,
        action: `act-${index}`,
        tool: index === 0 ? "shell" : "write_file",
      });
    }
    await waitFor(() => expect(view.container.querySelectorAll(".activity")).toHaveLength(2));
    expect(
      [...view.container.querySelectorAll(".activity__bot")].map((node) => node.textContent),
    ).toEqual(["Scout", "Quill"]);
  });
});
