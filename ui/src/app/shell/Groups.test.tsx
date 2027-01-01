import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Group, Preview, User } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import { GroupRow, NewGroupSheet } from "./Groups";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;

const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Launch",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
  everyone: "read",
  status: "idle",
  active_runs: [],
} as Group;

function renderRow(soloLocal?: boolean, preview?: Preview) {
  return render(() => (
    <GroupRow
      group={group}
      account={account}
      soloLocal={soloLocal}
      preview={preview}
      bots={[]}
      users={[]}
      active={false}
      status="idle"
      unread={false}
      waiting={null}
      onOpen={() => undefined}
    />
  ));
}

afterEach(() => {
  cleanup();
  setLocale("en-US");
});

describe("GroupRow", () => {
  it("hides the Public badge in a personal Local Deployment", () => {
    const solo = renderRow(true);
    expect(solo.container.textContent).not.toContain(t("group.public"));
    solo.unmount();

    // A shared Space, and a Local Space with another member, keep the badge.
    const shared = renderRow();
    expect(shared.container.textContent).toContain(t("group.public"));
    shared.unmount();
  });

  it("hides background work while the connection is uncertain", () => {
    const working = {
      ...group,
      background: [{ subagent: "s1", title: "Research", status: "running", run: "sub1" }],
    } as Group;
    const visible = render(() => (
      <GroupRow
        group={working}
        account={account}
        bots={[]}
        users={[]}
        active={false}
        status="idle"
        unread={false}
        waiting={null}
        onOpen={() => undefined}
      />
    ));
    expect(visible.container.textContent).toContain(t("chat.working"));
    visible.unmount();

    const uncertain = render(() => (
      <GroupRow
        group={working}
        account={account}
        bots={[]}
        users={[]}
        active={false}
        status="idle"
        connectionUncertain
        unread={false}
        waiting={null}
        onOpen={() => undefined}
      />
    ));
    expect(uncertain.container.textContent).not.toContain(t("chat.working"));
  });

  it("localizes an anchored failure preview in Chinese without rewriting prose", () => {
    setLocale("zh-CN");
    const failed = renderRow(undefined, {
      text: "I could not answer: the Provider cut the reply at its output limit",
      file: false,
    });
    expect(failed.container.querySelector(".roster__preview")?.textContent).toBe(
      t("chat.failure.truncated"),
    );
    failed.unmount();

    const quoted = renderRow(undefined, {
      text: 'It quoted "has no configured price" in passing.',
      file: false,
    });
    expect(quoted.container.querySelector(".roster__preview")?.textContent).toBe(
      'It quoted "has no configured price" in passing.',
    );
  });

  it("uses the Owner/Admin quota copy in a Group preview", () => {
    setLocale("zh-CN");
    const raw =
      "I could not answer: your monthly Space Model spending limit is reached ($1.00 / $2.00, resets 2026-12-01); ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model";
    const view = renderRow(undefined, { text: raw, file: false });
    expect(view.getByText(t("chat.failure.quota.member_limit_admin"))).toBeTruthy();
    expect(view.container.textContent).not.toContain("联系 Space 管理员");
  });

  it("formats anchored failure previews in English for both recorded and unread relevant previews", () => {
    setLocale("en-US");
    const budgetRaw =
      "I stopped this run at its next safe point because it reached its Action limit: actions used: 200 (limit: 200).";
    const recorded = renderRow(undefined, { text: budgetRaw, file: false });
    expect(
      recorded.getByText(t("chat.failure.budget_exceeded.actions", { limit: 200 })),
    ).toBeTruthy();
    recorded.unmount();

    const unread = render(() => (
      <GroupRow
        group={group}
        account={account}
        bots={[{ id: "b1", name: "Scout" } as unknown as Bot]}
        users={[]}
        active={false}
        status="idle"
        unread
        relevantPreview={{
          author: { kind: "bot", id: "b1" },
          text: "I could not answer: the Provider cut the reply at its output limit",
          file: false,
          card: false,
          at: "2026-01-01T00:00:00.000Z",
          seq: "1",
        }}
        waiting={null}
        onOpen={() => undefined}
      />
    ));
    expect(unread.getByText(`Scout: ${t("chat.failure.truncated")}`)).toBeTruthy();
    unread.unmount();
  });

  it("shows a phone draft under the name and lets a waiting Group keep its state", () => {
    const drafted = render(() => (
      <GroupRow
        group={group}
        account={account}
        bots={[]}
        users={[]}
        active={false}
        status="idle"
        unread={false}
        waiting={null}
        mobile
        draft="Ship the report"
        onOpen={() => undefined}
      />
    ));
    expect(drafted.container.querySelector("[data-roster-draft]")?.textContent).toBe("Draft: ");
    expect(drafted.container.textContent).toContain("Draft: Ship the report");
    drafted.unmount();

    const waiting = render(() => (
      <GroupRow
        group={group}
        account={account}
        bots={[]}
        users={[]}
        active={false}
        status="waiting"
        unread={false}
        waiting={{
          count: 1,
          primaryKind: "approval",
          targetEntry: {} as never,
          entries: [],
        }}
        mobile
        draft="Ship the report"
        onOpen={() => undefined}
      />
    ));
    expect(waiting.container.querySelector("[data-roster-state]")?.textContent).toBe(
      "Approval needed",
    );
    expect(waiting.container.textContent).not.toContain("Draft: Ship the report");
  });

  it("keeps Draft over Working over background work over the preview", () => {
    const preview: Preview = { text: "Latest reply", file: false };
    const workingDraft = render(() => (
      <GroupRow
        group={group}
        account={account}
        bots={[]}
        users={[]}
        active={false}
        status="working"
        unread={false}
        waiting={null}
        mobile
        draft="Ship the report"
        onOpen={() => undefined}
      />
    ));
    expect(workingDraft.container.querySelector("[data-roster-draft]")).toBeTruthy();
    expect(workingDraft.container.querySelector("[data-roster-state]")).toBeNull();
    workingDraft.unmount();

    const withBackground = {
      ...group,
      background: [{ subagent: "s1", title: "Research", status: "running", run: "sub1" }],
    } as Group;
    const working = render(() => (
      <GroupRow
        group={withBackground}
        account={account}
        bots={[]}
        users={[]}
        active={false}
        status="working"
        unread={false}
        waiting={null}
        preview={preview}
        onOpen={() => undefined}
      />
    ));
    expect(working.container.querySelector("[data-roster-state]")?.textContent).toBe("Working");
    expect(working.container.textContent).not.toContain("1 Subagent");
    working.unmount();

    const background = render(() => (
      <GroupRow
        group={withBackground}
        account={account}
        bots={[]}
        users={[]}
        active={false}
        status="idle"
        unread={false}
        waiting={null}
        preview={preview}
        onOpen={() => undefined}
      />
    ));
    expect(background.container.textContent).toContain("Working");
    expect(background.container.textContent).not.toContain("1 Subagent");
    expect(background.container.textContent).not.toContain("Latest reply");
    background.unmount();

    const fallback = render(() => (
      <GroupRow
        group={group}
        account={account}
        bots={[]}
        users={[]}
        active={false}
        status="idle"
        unread={false}
        waiting={null}
        preview={preview}
        onOpen={() => undefined}
      />
    ));
    expect(fallback.container.textContent).toContain("Latest reply");
    expect(fallback.container.textContent).not.toContain("1 Subagent");
    fallback.unmount();
  });
});

describe("NewGroupSheet", () => {
  it("notes shared memory and a Personal Model only when the new Group is shared", () => {
    space.reset();
    const saved = {
      ...space.bot,
      owner_memory_count: 2,
      uses_personal_model: true,
    } as Bot;
    const onOpenBotMemory = vi.fn();
    const onOpenBotModel = vi.fn();
    render(() => (
      <NewGroupSheet
        account={account}
        users={[{ id: "u2", display_name: "Grace" } as User]}
        bots={[saved]}
        computers={[]}
        onOpenBotMemory={onOpenBotMemory}
        onOpenBotModel={onOpenBotModel}
        onCreate={async () => null}
        onClose={() => {}}
      />
    ));

    const choices = [...document.querySelectorAll<HTMLInputElement>("input[type=checkbox]")];
    const botChoice = choices.find((input) =>
      input.closest("label")?.textContent?.includes(saved.name),
    );
    if (!botChoice) throw new Error("no Bot choice");
    flush(() => fireEvent.click(botChoice));
    expect(document.querySelector("[data-shared-memory-note]")).toBeNull();
    expect(document.querySelector("[data-shared-personal-model-note]")).toBeNull();

    const userChoice = choices.find((input) =>
      input.closest("label")?.textContent?.includes("Grace"),
    );
    if (!userChoice) throw new Error("no User choice");
    flush(() => fireEvent.click(userChoice));

    const note = document.querySelector("[data-shared-memory-note]");
    expect(note?.textContent).toContain(t("bot.share.memoryNote", { count: 2 }));
    const personal = document.querySelector("[data-shared-personal-model-note]");
    expect(personal?.textContent).toContain(t("bot.share.personalModelNote"));

    const memoryAction = [...(note?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
      (button) => button.textContent?.trim() === t("bot.share.memoryAction"),
    );
    if (!memoryAction) throw new Error("no memory action");
    flush(() => fireEvent.click(memoryAction));
    expect(onOpenBotMemory).toHaveBeenCalledWith(saved.id);

    const switchModel = [...(personal?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
      (button) => button.textContent?.trim() === t("bot.share.switchModel"),
    );
    if (!switchModel) throw new Error("no switch model action");
    flush(() => fireEvent.click(switchModel));
    expect(onOpenBotModel).toHaveBeenCalledWith(saved.id);
  });
});
