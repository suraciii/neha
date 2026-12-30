import { cleanup, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { Account, ChatStatus, Group, Message } from "@/shared/api";
import { chatPortsFromFlat } from "./chatPorts.testkit";
import { ChatViewProvider, useChatView } from "./context";

afterEach(cleanup);

const account = {
  id: "u1",
  display_name: "Ada",
  role: "owner",
  is_admin: true,
} as Account;

const team = {
  id: "g1",
  name: "Team",
  owner: "u1",
  created: "2026-01-01T00:00:00.000Z",
  members: [],
  status: "idle",
  active_runs: [],
} as Group;

function Probe() {
  const chat = useChatView();
  return (
    <div>
      <span data-testid="messages">{chat.session.messages().length}</span>
      <span data-testid="status">{chat.session.status()}</span>
      <span data-testid="group">{chat.team.group()?.name ?? "none"}</span>
      <span data-testid="account">{chat.workspace.account().display_name}</span>
    </div>
  );
}

function text(view: ReturnType<typeof render>, id: string): string {
  return view.getByTestId(id).textContent ?? "";
}

// The ports carry accessors, not snapshots: a value change in the page's
// signals must reach a surface reading the Chat context, including through a
// nested provider that overrides only one port field (as a Group Thread does).
describe("ChatView context ports", () => {
  it("keeps port accessors reactive through the provider", () => {
    const [messages, setMessages] = createSignal<Message[]>([]);
    const [status, setStatus] = createSignal<ChatStatus>("idle");
    const [group, setGroup] = createSignal<Group | null>(null);
    const [viewer, setViewer] = createSignal<Account>(account);
    const flat = {
      get messages() {
        return messages();
      },
      get status() {
        return status();
      },
      get group() {
        return group();
      },
      get account() {
        return viewer();
      },
    };
    const view = render(() => (
      <ChatViewProvider value={chatPortsFromFlat(flat)}>
        <Probe />
      </ChatViewProvider>
    ));

    expect(text(view, "messages")).toBe("0");
    expect(text(view, "status")).toBe("idle");
    expect(text(view, "group")).toBe("none");
    expect(text(view, "account")).toBe("Ada");

    flush(() => {
      setMessages([{ id: "m1" } as Message]);
      setStatus("working");
      setGroup(team);
      setViewer({ ...account, display_name: "Grace" });
    });

    expect(text(view, "messages")).toBe("1");
    expect(text(view, "status")).toBe("working");
    expect(text(view, "group")).toBe("Team");
    expect(text(view, "account")).toBe("Grace");
  });

  it("lets a nested provider override one port while inheriting the rest", () => {
    const [threadMessages, setThreadMessages] = createSignal<Message[]>([]);
    const outer = chatPortsFromFlat({
      messages: [],
      status: "idle",
      group: team,
      account,
    });
    const inner = {
      ...outer,
      session: { ...outer.session, messages: () => threadMessages() },
    };
    const view = render(() => (
      <ChatViewProvider value={outer}>
        <ChatViewProvider value={inner}>
          <Probe />
        </ChatViewProvider>
      </ChatViewProvider>
    ));

    expect(text(view, "messages")).toBe("0");
    expect(text(view, "group")).toBe("Team");
    expect(text(view, "account")).toBe("Ada");

    flush(() => setThreadMessages([{ id: "t1" } as Message]));
    expect(text(view, "messages")).toBe("1");
    expect(text(view, "group")).toBe("Team");
  });
});
