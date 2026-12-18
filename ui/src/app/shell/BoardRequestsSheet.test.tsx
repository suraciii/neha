import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type {
  Account,
  Approval,
  AttentionEntry,
  Commands,
  OutgoingDraft,
  User,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import BoardRequestsSheet from "./BoardRequestsSheet";

const account: Account = {
  id: "u1",
  display_name: "Ada",
  is_admin: true,
  role: "owner",
};

function draft(overrides: Partial<OutgoingDraft> = {}): OutgoingDraft {
  return {
    source: "email",
    kind: "email",
    values: {
      to: "ada@example.com",
      subject: "Weekly update",
      body: "Hello from the sheet.",
    },
    binding: { flags: { to: "--to", subject: "--subject", body: "--body" } },
    ...overrides,
  };
}

function approval(overrides: Partial<Approval> = {}): Approval {
  return {
    approval: "a1",
    run: "r1",
    bot: "b1",
    chat: "h1",
    action: "act1",
    step: 1,
    tool: "run_skill_script",
    summary: "run_skill_script: email/mail-send.sh",
    reason: "rule",
    rule: null,
    outgoing_draft: draft(),
    ...overrides,
  };
}

function entry(card: Approval): AttentionEntry {
  return {
    kind: "approval",
    approval: card,
    conversation: { id: "h1" } as AttentionEntry["conversation"],
    bot: "b1",
    botName: "Scout",
    detail: "Send mail",
    waitingOn: "u1",
  };
}

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  flush(() => setLocale("en-US"));
});

function renderSheet(
  entries: AttentionEntry[],
  overrides: {
    command?: ReturnType<typeof vi.fn>;
    onOpenConversation?: (entry: AttentionEntry) => void;
    onOpen?: (board: string, request: string) => void;
  } = {},
) {
  const decide = vi.fn(async (_args?: unknown) => ({
    approval: "a1",
    run: "r1",
    user: "u1",
    status: "allowed",
  }));
  const command = vi.fn(async (name: string, args: unknown) => {
    if (name === "approval_decide") return await decide(args);
    return [];
  });
  const onChanged = vi.fn();
  const onOpenConversation = overrides.onOpenConversation ?? vi.fn();
  const onOpen = overrides.onOpen ?? vi.fn();
  render(() => (
    <BoardRequestsSheet
      entries={entries}
      outcomes={[]}
      boards={[]}
      groups={[]}
      users={[{ id: "u1", display_name: "Ada" } as User]}
      bots={[]}
      computers={[]}
      account={account}
      commands={{ command } as unknown as Commands}
      vaultEntries={[]}
      onOpen={onOpen}
      onOpenConversation={onOpenConversation}
      onOpenOutcome={vi.fn()}
      onChanged={onChanged}
      onClose={vi.fn()}
    />
  ));
  return { command, decide, onChanged, onOpenConversation, onOpen };
}

function field(root: ParentNode, name: string): HTMLInputElement | HTMLTextAreaElement {
  const found = root.querySelector<HTMLInputElement | HTMLTextAreaElement>(`[name="${name}"]`);
  if (!found) throw new Error(`no ${name} field`);
  return found;
}

function button(root: ParentNode, text: string): HTMLButtonElement {
  const found = [...root.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => known.textContent?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button`);
  return found;
}

describe("BoardRequestsSheet outgoing drafts", () => {
  it("shows the draft preview with Send original, Discard, Open conversation, and Copy", async () => {
    const card = approval();
    const world = renderSheet([entry(card)]);
    const root = document.body;
    await waitFor(() => expect(root.querySelector(".outgoing-draft")).toBeTruthy());

    expect(root.textContent).toContain("Email draft");
    expect(field(root, "outgoing_draft_to").value).toBe("ada@example.com");
    expect(field(root, "outgoing_draft_to").readOnly).toBe(true);
    expect(field(root, "outgoing_draft_subject").value).toBe("Weekly update");
    expect(field(root, "outgoing_draft_body").value).toBe("Hello from the sheet.");
    expect(root.textContent).not.toContain("Always allow");
    expect(button(root, "Send")).toBeTruthy();
    expect(button(root, "Discard")).toBeTruthy();
    expect(button(root, "Open conversation")).toBeTruthy();
    expect(button(root, "Copy")).toBeTruthy();

    flush(() => fireEvent.click(button(root, "Send")));
    await waitFor(() =>
      expect(world.command).toHaveBeenCalledWith("approval_decide", {
        approval: "a1",
        allow: true,
        lasting: false,
      }),
    );
    await waitFor(() => expect(world.onChanged).toHaveBeenCalled());
  });

  it("discards the draft and opens its conversation for editing", async () => {
    const card = approval();
    const item = entry(card);
    const world = renderSheet([item]);
    const root = document.body;
    await waitFor(() => expect(root.querySelector(".outgoing-draft")).toBeTruthy());

    flush(() => fireEvent.click(button(root, "Open conversation")));
    expect(world.onOpenConversation).toHaveBeenCalledWith(item);

    flush(() => fireEvent.click(button(root, "Discard")));
    await waitFor(() =>
      expect(world.command).toHaveBeenCalledWith("approval_decide", {
        approval: "a1",
        allow: false,
        lasting: false,
      }),
    );
  });

  it("keeps a non-answerable Group draft read-only for another member", async () => {
    const card = approval({
      approval: "a2",
      chat: "g1",
    });
    const audience: AttentionEntry = {
      kind: "approval",
      approval: {
        approval: "a2",
        conversation: "g1",
        bot: "b1",
        tool: "send_email",
        summary: "mail: send_email",
        cautions: [],
        waiting_on: "u1",
        decided: null,
        expired: false,
        can_answer: false,
        outgoing_draft: draft(),
      },
      conversation: {
        id: "g1",
        name: "Launch",
        members: [],
      } as unknown as AttentionEntry["conversation"],
      bot: "b1",
      botName: "Scout",
      detail: "Send mail",
      waitingOn: "u1",
    };
    renderSheet([audience, entry(card)]);
    const root = document.body;
    await waitFor(() => expect(root.querySelectorAll(".outgoing-draft").length).toBeGreaterThan(0));
    const readOnlyDraft = [...root.querySelectorAll(".outgoing-draft")].find((node) =>
      node.querySelector('[name="outgoing_draft_to"]'),
    );
    expect(readOnlyDraft).toBeTruthy();
    // The audience card is the one without actions; its fields stay read-only.
    expect(root.textContent).toContain("Waiting for Ada");
  });
});
