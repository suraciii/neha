import { cleanup, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { AttentionEntry, Chat, Group } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { accountOf, botOf, chatOf } from "@/test/builders";
import { GroupRow } from "./Groups";
import Roster from "./Roster.testkit";

const account = accountOf();
const bot = botOf({ picture: null });
const chat = chatOf({
  bot_name: "Scout",
  bot_picture: null,
  bot_usable: true,
  background: [{ subagent: "s1", title: "Research", status: "running", run: "sub1" }],
});
const group = {
  id: "g1",
  owner: "u1",
  name: "Team",
  created: "2026-01-01T00:00:00.000Z",
  members: [],
  status: "idle",
  active_runs: [],
  background: chat.background,
} as Group;

const base = {
  account,
  bots: [bot],
  chats: [chat],
  activeChat: null,
  previews: {},
  statuses: { h1: "idle" as const },
  progress: {},
  unread: {},
  attention: [],
  libraryOpen: false,
  computers: [],
  canCreateBot: false,
  mobile: false,
  onCreateBot: async () => null,
  onChat: () => {},
  onDetails: () => {},
  onDelete: () => {},
  onStart: () => {},
  onNameBot: () => {},
  onSearch: () => {},
  searchOpen: false,
  newBotRequest: 0,
  onPlugins: () => {},
  onSettings: () => {},
  onSignOut: () => {},
  notificationBusy: () => false,
  notificationMuted: () => false,
  onNotificationMute: async () => true,
  workspaceFailed: false,
  readFailed: false,
  onRetryWorkspace: () => {},
};

function groupRow(overrides: Partial<Parameters<typeof GroupRow>[0]> = {}) {
  return (
    <GroupRow
      group={group}
      account={account}
      bots={[bot]}
      users={[]}
      active={false}
      status="idle"
      unread={false}
      waiting={null}
      onOpen={() => {}}
      {...overrides}
    />
  );
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("roster Subagent status", () => {
  it("keeps an idle Chat idle while its secondary line counts background work", () => {
    const view = render(() => <Roster {...base} />);
    const row = view.container.querySelector(".roster__row");
    expect(row?.querySelector(".roster__preview")?.textContent).toBe("1 Subagent");
    expect(row?.querySelector(".roster__state--working")).toBeNull();
  });

  it("raises a waiting Subagent above Working and Unread", () => {
    const waitingChat = {
      ...chat,
      background: [{ subagent: "s1", title: "Research", status: "waiting", run: "sub1" }],
    } as Chat;
    const entry: AttentionEntry = {
      kind: "approval",
      approval: {
        approval: "a1",
        run: "sub1",
        bot: "b1",
        chat: "h1",
        action: "act",
        step: 1,
        tool: "shell",
        summary: "run",
        reason: "rule",
        rule: null,
        decided: null,
      },
      conversation: waitingChat,
      bot: "b1",
      botName: "Scout",
      detail: "",
      waitingOn: "u1",
    };
    const view = render(() => (
      <Roster
        {...base}
        chats={[waitingChat]}
        statuses={{ h1: "working" }}
        unread={{ h1: true }}
        attention={[entry]}
      />
    ));
    const row = view.container.querySelector(".roster__row");
    expect(row?.querySelector(".roster__state--waiting")?.textContent).toBe("Waiting on you");
    expect(row?.querySelector(".roster__state--working")).toBeNull();
    expect(row?.querySelector(".roster__state--unread")).toBeNull();
  });

  it("keeps Unread dot and preview without replacing the row with Unread activity", () => {
    const view = render(() => <Roster {...base} unread={{ h1: true }} />);
    const row = view.container.querySelector(".roster__row");
    expect(row?.getAttribute("data-unread")).toBe("true");
    expect(row?.querySelector(".bav")?.className).toContain("bav--unread");
    expect(row?.textContent).not.toContain("Unread activity");
  });

  it("uses the same precedence and plural count for Groups only when L1 waits", () => {
    const idle = render(groupRow);
    expect(idle.container.querySelector(".roster__preview")?.textContent).toBe("1 Subagent");
    idle.unmount();

    const waitingGroup = {
      ...group,
      background: [
        { subagent: "s1", title: "Research", status: "waiting", run: "sub1" },
        { subagent: "s2", title: "Review", status: "running", run: "sub2" },
      ],
    } as Group;
    const waiting = render(() =>
      groupRow({
        group: waitingGroup,
        status: "working",
        unread: true,
        waiting: {
          count: 2,
          primaryKind: "approval",
          targetEntry: {} as AttentionEntry,
          entries: [],
        },
      }),
    );
    expect(waiting.container.querySelector(".roster__state--waiting")?.textContent).toBe(
      "2 waiting for you",
    );
    expect(waiting.container.textContent).not.toContain("2 Subagents");
    waiting.unmount();

    const withoutL1 = render(() =>
      groupRow({ group: waitingGroup, status: "waiting", unread: true }),
    );
    expect(withoutL1.container.textContent).not.toContain("waiting for you");
    expect(withoutL1.container.textContent).toContain("2 Subagents");
  });
});

describe("roster failure previews", () => {
  it("explains an anchored legacy failure in the Chinese roster and Group row", () => {
    flush(() => setLocale("zh-CN"));
    const idleChat = { ...chat, background: [] } as Chat;
    const raw =
      "I could not answer: the Provider rejected the credential (HTTP 401): invalid API key";
    const rosterView = render(() => (
      <Roster {...base} chats={[idleChat]} previews={{ h1: { text: raw, file: false } }} />
    ));
    expect(rosterView.container.querySelector(".roster__preview")?.textContent).toBe(
      t("chat.failure.auth_failed"),
    );
    rosterView.unmount();

    const idleGroup = { ...group, background: [] } as Group;
    const groupView = render(() =>
      groupRow({
        group: idleGroup,
        preview: { text: "The Model returned an empty reply.", file: false },
      }),
    );
    expect(groupView.container.querySelector(".roster__preview")?.textContent).toBe(
      t("chat.failure.empty_reply"),
    );
  });

  it("keeps a normal Message that quotes a failure phrase as written", () => {
    flush(() => setLocale("zh-CN"));
    const idleChat = { ...chat, background: [] } as Chat;
    const quoted = 'The log quoted "The Model returned an empty reply." as an example.';
    const rosterView = render(() => (
      <Roster {...base} chats={[idleChat]} previews={{ h1: { text: quoted, file: false } }} />
    ));
    expect(rosterView.container.querySelector(".roster__preview")?.textContent).toBe(quoted);
    rosterView.unmount();

    const normal = 'It mentioned "has no configured price" in passing.';
    const groupView = render(() =>
      groupRow({
        group: { ...group, background: [] } as Group,
        preview: { text: normal, file: false },
      }),
    );
    expect(groupView.container.querySelector(".roster__preview")?.textContent).toBe(normal);
  });

  it("formats anchored budget and failure previews in English roster rows", () => {
    flush(() => setLocale("en-US"));
    const idleChat = { ...chat, background: [] } as Chat;
    const budgetRaw =
      "I stopped this run at its next safe point because it reached its wall-clock limit: 3731.533s elapsed (limit: 3600s).";
    const rosterView = render(() => (
      <Roster {...base} chats={[idleChat]} previews={{ h1: { text: budgetRaw, file: false } }} />
    ));
    expect(
      rosterView.getByText(t("chat.failure.budget_exceeded.wall_clock", { limit: "1h" })),
    ).toBeTruthy();
    rosterView.unmount();

    const authRaw =
      "I could not answer: the Provider rejected the credential (HTTP 401): invalid API key";
    const authView = render(() => (
      <Roster {...base} chats={[idleChat]} previews={{ h1: { text: authRaw, file: false } }} />
    ));
    expect(authView.getByText(t("chat.failure.auth_failed"))).toBeTruthy();
  });
});
