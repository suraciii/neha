import { cleanup, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  AttentionEntry,
  Bot,
  Chat,
  ComputerUpdateNotice,
  Group,
  User,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import Roster from "./Roster.testkit";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;

interface Stats {
  [key: string]: number;
}

// The roster must read its props through its index, not scan a list per row.
// A counted array records the predicate visits a linear scan would spend.
function counted<T>(label: string, items: T[], stats: Stats): T[] {
  const list = [...items];
  for (const method of ["find", "some"] as const) {
    const original = (list[method] as (...args: unknown[]) => unknown).bind(list);
    Object.defineProperty(list, method, {
      value: (...args: unknown[]) => {
        const key = `${label}.${method}`;
        stats[`${key}.calls`] = (stats[`${key}.calls`] ?? 0) + 1;
        const predicate = args[0];
        if (typeof predicate === "function") {
          args[0] = (value: T, index: number, array: T[]) => {
            stats[`${key}.comparisons`] = (stats[`${key}.comparisons`] ?? 0) + 1;
            return (predicate as (value: T, index: number, array: T[]) => unknown)(
              value,
              index,
              array,
            );
          };
        }
        return original(...args);
      },
      enumerable: false,
      configurable: true,
    });
  }
  return list;
}

function bot(id: string, owner: string): Bot {
  return {
    id,
    owner,
    name: `Bot ${id}`,
    picture: null,
    primary: false,
    read_grants: [],
  } as unknown as Bot;
}

function chat(id: string, botId: string, usable = true): Chat {
  return {
    id,
    owner: "u1",
    bot: botId,
    bot_name: `Bot ${botId}`,
    bot_picture: null,
    bot_usable: usable,
    status: "idle",
    active_run: null,
    plan: null,
  } as unknown as Chat;
}

const base = {
  account,
  bots: [] as Bot[],
  chats: [] as Chat[],
  activeChat: null,
  previews: {},
  statuses: {},
  progress: {},
  unread: {},
  attention: [] as AttentionEntry[],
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

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
  vi.restoreAllMocks();
});

describe("the roster's indexed props", () => {
  it("maps rows through the memoized index without scanning each list per row", () => {
    const stats: Stats = {};
    const users = [
      { id: "u2", display_name: "User Two", role: "member" },
      { id: "u3", display_name: "User Three", role: "member" },
    ] as unknown as User[];
    const bots = Array.from({ length: 24 }, (_, index) =>
      bot(`b${index + 1}`, index === 0 ? "u1" : index % 2 === 0 ? "u2" : "u3"),
    );
    const chats = bots.map((known, index) => chat(`h${index + 1}`, known.id));
    const groups = [
      {
        id: "g1",
        owner: "u1",
        name: "Team",
        created: "2026-01-01T00:00:00.000Z",
        members: [],
        status: "idle",
        active_runs: [],
      } as unknown as Group,
    ];
    const attention = chats.slice(0, 12).map(
      (known) =>
        ({
          kind: "question",
          question: { question: `q-${known.id}`, decision: null },
          conversation: known,
          bot: known.bot,
          botName: "Bot",
          detail: "answers a question",
        }) as unknown as AttentionEntry,
    );

    const view = render(() => (
      <Roster
        {...base}
        bots={counted("bots", bots, stats)}
        users={counted("users", users, stats)}
        chats={counted("chats", chats, stats)}
        groups={counted("groups", groups, stats)}
        attention={counted("attention", attention, stats)}
        activeChat={chats[0] ?? null}
        activeGroup={groups[0] ?? null}
      />
    ));
    flush();

    const rows = [...view.container.querySelectorAll<HTMLElement>("[data-bot-row]")];
    expect(rows.map((row) => row.dataset.botRow)).toEqual(bots.map((known) => known.id));
    expect(rows[0]?.querySelector(".roster__name")?.textContent).toBe("Bot b1");
    // A Bot another User owns names that User through the indexed lookup.
    expect(rows[1]?.querySelector(".roster__badge")?.textContent).toBe("User Three");
    expect(view.container.querySelector('[data-group-item="g1"]')).not.toBeNull();
    expect(stats).toEqual({});
  });

  it("keeps unavailable chats after Bot rows and preserves the empty state", () => {
    const usable = chat("h1", "b1");
    const unavailable = chat("h9", "b9", false);
    const view = render(() => (
      <Roster
        {...base}
        bots={[bot("b1", "u1")]}
        chats={[usable, unavailable]}
        activeChat={usable}
      />
    ));
    flush();

    const botRow = view.container.querySelector('[data-bot-row="b1"]');
    const chatRow = view.container.querySelector('[data-chat-row="h9"]');
    if (!botRow || !chatRow) throw new Error("missing roster row");
    expect(botRow.compareDocumentPosition(chatRow) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    cleanup();
    const empty = render(() => <Roster {...base} />);
    flush();
    expect(empty.container.querySelector(".roster__empty")).not.toBeNull();
  });

  it("distinguishes space_outdated from update_required in the roster attention label", () => {
    const notice = (id: string, status: ComputerUpdateNotice["status"]): ComputerUpdateNotice => ({
      computer_id: id,
      name: `Computer ${id}`,
      status,
    });

    const outdated = render(() => (
      <Roster
        {...base}
        computerUpdates={[notice("c1", "space_outdated")]}
        onOpenAttention={() => {}}
      />
    ));
    flush();
    expect(
      outdated.container.querySelector("[data-attention-inbox]")?.getAttribute("aria-label"),
    ).toBe("Space needs an update");

    flush(() => setLocale("zh-CN"));
    expect(
      outdated.container.querySelector("[data-attention-inbox]")?.getAttribute("aria-label"),
    ).toBe("Space 需要更新");

    cleanup();
    flush(() => setLocale("en-US"));
    const mixed = render(() => (
      <Roster
        {...base}
        computerUpdates={[notice("c1", "space_outdated"), notice("c2", "update_required")]}
        onOpenAttention={() => {}}
      />
    ));
    flush();
    expect(
      mixed.container.querySelector("[data-attention-inbox]")?.getAttribute("aria-label"),
    ).toBe("Updates needed");
  });
});
