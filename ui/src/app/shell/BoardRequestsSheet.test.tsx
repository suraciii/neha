import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type {
  Account,
  Approval,
  AttentionEntry,
  BoardTaskOutcome,
  BoardView,
  Bot,
  Commands,
  Group,
  OutgoingDraft,
  User,
  VaultEntry,
  VaultRequest,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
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

function credentialEntry(request: VaultRequest, botName = "Scout"): AttentionEntry {
  return {
    kind: "credential",
    request,
    conversation: { id: request.chat } as AttentionEntry["conversation"],
    bot: request.bot,
    botName,
    detail: request.label,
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
    outcomes?: BoardTaskOutcome[];
    boards?: BoardView[];
    groups?: Group[];
    bots?: Bot[];
    vaultEntries?: VaultEntry[];
    onOpenConversation?: (entry: AttentionEntry) => void;
    onOpen?: (board: string, request: string) => void;
    onOpenOutcome?: (outcome: BoardTaskOutcome) => void;
    onOpenPage?: (page: string, outcome: BoardTaskOutcome) => void;
    onMarkSeen?: () => void;
  } = {},
) {
  const decide = vi.fn(async (_args?: unknown) => ({
    approval: "a1",
    run: "r1",
    user: "u1",
    status: "allowed",
  }));
  const command =
    overrides.command ??
    vi.fn(async (name: string, args: unknown): Promise<unknown> => {
      if (name === "approval_decide") return await decide(args);
      return [];
    });
  const onChanged = vi.fn();
  const onOpenConversation = overrides.onOpenConversation ?? vi.fn();
  const onOpen = overrides.onOpen ?? vi.fn();
  const onOpenOutcome = overrides.onOpenOutcome ?? vi.fn();
  const onOpenPage = overrides.onOpenPage ?? vi.fn();
  const onMarkSeen = overrides.onMarkSeen ?? vi.fn();
  render(() => (
    <BoardRequestsSheet
      entries={entries}
      outcomes={overrides.outcomes ?? []}
      boards={overrides.boards ?? []}
      groups={overrides.groups ?? []}
      users={[{ id: "u1", display_name: "Ada" } as User]}
      bots={overrides.bots ?? []}
      computers={[]}
      account={account}
      commands={{ command } as unknown as Commands}
      vaultEntries={overrides.vaultEntries ?? []}
      onOpen={onOpen}
      onOpenConversation={onOpenConversation}
      onOpenOutcome={onOpenOutcome}
      onOpenPage={onOpenPage}
      onChanged={onChanged}
      onMarkSeen={onMarkSeen}
      onClose={vi.fn()}
    />
  ));
  return {
    command,
    decide,
    onChanged,
    onOpenConversation,
    onOpen,
    onOpenOutcome,
    onOpenPage,
    onMarkSeen,
  };
}

function field(root: ParentNode, name: string): HTMLInputElement | HTMLTextAreaElement {
  const found = root.querySelector<HTMLInputElement | HTMLTextAreaElement>(`[name="${name}"]`);
  if (!found) throw new Error(`no ${name} field`);
  return found;
}

function button(root: ParentNode, text: string): HTMLButtonElement {
  const found = [...root.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => (known.textContent?.trim() || known.getAttribute("aria-label")) === text,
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

function boardFixture(overrides: Partial<BoardView> = {}): BoardView {
  return {
    board: "board1",
    owner: "u1",
    name: "Launch Board",
    claimants: [],
    tags: [],
    created: "2026-01-01T00:00:00.000Z",
    standalone: true,
    members: [{ member: { kind: "user", id: "u1" }, role: "manage" }],
    archived: false,
    ...overrides,
  };
}

function outcome(overrides: Partial<BoardTaskOutcome> = {}): BoardTaskOutcome {
  return {
    board: "board1",
    board_name: "Launch Board",
    task: "t1",
    thread: "th1",
    title: "Prepare launch",
    state: "completed",
    result_hint: "Done",
    files: [],
    pages: [],
    at: "2026-01-01T09:00:00.000Z",
    seq: "10",
    ...overrides,
  };
}

function plainApproval(overrides: Partial<Approval> = {}): Approval {
  return {
    ...approval(),
    approval: "a2",
    action: "act2",
    outgoing_draft: null,
    ...overrides,
  };
}

function bucket(root: ParentNode, name: string): HTMLElement {
  const found = root.querySelector<HTMLElement>(`.board-requests-sheet__bucket--${name}`);
  if (!found) throw new Error(`no ${name} bucket`);
  return found;
}

describe("BoardRequestsSheet action groups", () => {
  afterEach(() => {
    delete (window as { nehaDesktop?: unknown }).nehaDesktop;
  });

  it("localizes a failure sentence in an Outcome title and result hint", async () => {
    flush(() => setLocale("zh-CN"));
    const title = "I could not answer: the Provider cut the reply at its output limit";
    const hint = "The Model returned an empty reply.";
    renderSheet([], {
      boards: [boardFixture()],
      outcomes: [
        outcome({
          task: "t-fail-localized",
          state: "failed",
          title,
          result_hint: hint,
        }),
      ],
    });
    const root = document.body;
    await waitFor(() => expect(root.textContent).toContain(t("chat.failure.truncated")));
    expect(root.textContent).toContain(t("chat.failure.empty_reply"));
    expect(root.textContent).not.toContain("Provider cut");
    expect(root.textContent).not.toContain(hint);
  });

  it("groups by action with real counts and keeps files inside one completed Task row", async () => {
    const waiting = entry(plainApproval());
    const world = renderSheet([waiting], {
      boards: [boardFixture()],
      outcomes: [
        outcome({
          task: "t-fail",
          state: "failed",
          title: "Transcribe",
          result_hint: "Connection interrupted",
        }),
        outcome({
          task: "t-done",
          title: "Two deliverables",
          files: [
            { id: "f1", name: "one.pdf" },
            { id: "f2", name: "two.pdf" },
            { id: "f3", name: "three.pdf" },
          ],
          pages: [{ id: "pg1", title: "Plan" }],
        }),
        outcome({ task: "t-bare", seq: "11", title: "Finished without files" }),
      ],
    });
    const root = document.body;
    await waitFor(() => expect(bucket(root, "waiting")).toBeTruthy());

    const names = [...root.querySelectorAll<HTMLElement>(".board-requests-sheet__bucket")].map(
      (node) => node.className,
    );
    expect(names.map((name) => name.match(/bucket--(\w+)/)?.[1])).toEqual([
      "waiting",
      "retry",
      "done",
    ]);
    expect(bucket(root, "waiting").textContent).toContain("1");
    expect(bucket(root, "retry").textContent).toContain("1");
    expect(bucket(root, "done").textContent).toContain("2");
    expect(root.querySelectorAll("[data-completed-task]")).toHaveLength(2);
    expect(root.querySelector('[data-completed-task="t-done"]')?.textContent).toContain("one.pdf");
    expect(root.querySelector('[data-completed-task="t-bare"]')?.textContent).toContain(
      "Finished without files",
    );
    // The source stays inside the row, and the failure is not a mixed total.
    expect(bucket(root, "retry").textContent).toContain("Launch Board");
    expect(bucket(root, "retry").textContent).toContain("Connection interrupted");
    expect(bucket(root, "retry").textContent).not.toContain("2");
    // A mixed failed and completed batch hides the one-watermark group action.
    expect(root.querySelector("[data-mark-seen]")).toBeNull();
    expect(world.onChanged).not.toHaveBeenCalled();
  });

  it("shows Mark seen beside Completed only when no failed result is present", async () => {
    const world = renderSheet([], {
      boards: [boardFixture()],
      outcomes: [outcome({ task: "t1" }), outcome({ task: "t2", seq: "11" })],
    });
    const mark = await waitFor(() => {
      const found = document.body.querySelector<HTMLButtonElement>("[data-mark-seen]");
      if (!found) throw new Error("no mark seen");
      return found;
    });
    expect(mark.closest(".board-requests-sheet__bucket--done")).toBeTruthy();
    flush(() => fireEvent.click(mark));
    expect(world.onMarkSeen).toHaveBeenCalledTimes(1);
  });

  it("hides Mark seen when a failed progress row shares the completed batch", async () => {
    renderSheet([], {
      boards: [boardFixture({ archived: true })],
      outcomes: [outcome({ task: "t1", state: "failed" }), outcome({ task: "t2", seq: "11" })],
    });
    await waitFor(() =>
      expect(document.body.querySelector(".board-requests-sheet__bucket--progress")).toBeTruthy(),
    );
    expect(document.body.querySelector("[data-mark-seen]")).toBeNull();
  });

  it("keeps a read-only failed Task as progress without a Retry action", async () => {
    const readOnly = boardFixture({
      owner: "u2",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    });
    const onOpen = vi.fn();
    renderSheet([], {
      boards: [readOnly],
      outcomes: [
        outcome({
          task: "t-progress",
          state: "failed",
          title: "Only readable",
          result_hint: "Cannot write here",
        }),
      ],
      onOpenOutcome: onOpen,
    });
    const progress = await waitFor(() => bucket(document.body, "progress"));
    expect(progress.textContent).toContain("Only readable");
    expect(progress.textContent).toContain("Cannot write here");
    expect(progress.querySelector("[data-retry-task]")).toBeNull();
    const openTask = button(progress, "Open task");
    flush(() => fireEvent.click(openTask));
    expect(onOpen).toHaveBeenCalledWith(expect.objectContaining({ task: "t-progress" }));
    expect(document.body.querySelector(".board-requests-sheet__bucket--retry")).toBeNull();
    expect(document.body.querySelector(".board-requests-sheet__bucket--done")).toBeNull();
  });

  it("sends one task_reopen per press and moves focus to the next retry on success", async () => {
    const world = renderSheet([], {
      boards: [boardFixture()],
      outcomes: [
        outcome({ task: "t-first", state: "failed", title: "First", seq: "10" }),
        outcome({ task: "t-second", state: "failed", title: "Second", seq: "11" }),
      ],
    });
    await waitFor(() => expect(bucket(document.body, "retry")).toBeTruthy());
    let release: (() => void) | undefined;
    world.command.mockImplementation((name: string) => {
      if (name === "task_reopen") {
        return new Promise((resolve) => {
          release = () => resolve({ task: "t-first", state: "ready" });
        });
      }
      return Promise.resolve([]);
    });
    const first = document.body.querySelector<HTMLElement>('[data-retry-row="t-first"]')!;
    const retry = button(first, "Retry");
    flush(() => fireEvent.click(retry));
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(world.command.mock.calls.filter(([name]) => name === "task_reopen")).toHaveLength(1),
    );
    expect(retry.disabled).toBe(true);
    flush(() => release?.());
    await waitFor(() =>
      expect(
        document.body.querySelector('[data-settled-item="task:t-first:10"]')?.textContent,
      ).toContain("Requeued to retry"),
    );
    expect(document.body.textContent).not.toContain("Completed · First");
    await waitFor(() =>
      expect(
        document.activeElement?.closest("[data-retry-row]")?.getAttribute("data-retry-row"),
      ).toBe("t-second"),
    );
    expect(world.onChanged).toHaveBeenCalled();
  });

  it("keeps a failed retry in place, shows the error, rereads authority, and does not resend", async () => {
    const world = renderSheet([], {
      boards: [boardFixture()],
      outcomes: [outcome({ task: "t-fail", state: "failed", title: "Retry me", seq: "10" })],
    });
    await waitFor(() =>
      expect(document.body.querySelector("[data-retry-task=t-fail]")).toBeTruthy(),
    );
    world.command.mockImplementation((name: string) => {
      if (name === "task_reopen") return Promise.reject(new Error("Permission changed"));
      return Promise.resolve([]);
    });
    const retry = document.body.querySelector<HTMLButtonElement>("[data-retry-task=t-fail]")!;
    flush(() => fireEvent.click(retry));
    await waitFor(() =>
      expect(document.body.querySelector('[role="alert"]')?.textContent).toContain(
        "cannot complete this request",
      ),
    );
    expect(document.body.querySelector('[data-retry-row="t-fail"]')).toBeTruthy();
    expect(retry.disabled).toBe(false);
    expect(world.onChanged).toHaveBeenCalledTimes(1);
    expect(world.command.mock.calls.filter(([name]) => name === "task_reopen")).toHaveLength(1);
  });

  it("keeps completed results after answering the last waiting request", async () => {
    const world = renderSheet([entry(plainApproval())], {
      boards: [boardFixture()],
      outcomes: [outcome({ task: "t-kept", title: "Keep me" })],
    });
    const row = await waitFor(() => {
      const found = document.body.querySelector<HTMLElement>('[data-attention-item="a2"]');
      if (!found) throw new Error("no approval row");
      return found;
    });
    flush(() => fireEvent.click(button(row, "Allow once")));
    await waitFor(() =>
      expect(world.command).toHaveBeenCalledWith("approval_decide", {
        approval: "a2",
        allow: true,
        lasting: false,
      }),
    );
    await waitFor(() =>
      expect(document.body.querySelector('[data-settled-item="a2"]')).toBeTruthy(),
    );
    expect(document.body.querySelector(".board-requests-sheet__bucket--done")).toBeTruthy();
    expect(document.body.querySelector('[data-completed-task="t-kept"]')).toBeTruthy();
  });

  it("renders browser file downloads and opens Pages through the viewer callback", async () => {
    const outcomeWithFiles = outcome({
      task: "t1",
      files: [{ id: "f1", name: "report.txt" }],
      pages: [{ id: "pg1", title: "Launch Report" }],
    });
    const world = renderSheet([], {
      boards: [boardFixture()],
      outcomes: [outcomeWithFiles],
    });
    const file = await waitFor(() => {
      const found = document.body.querySelector<HTMLAnchorElement>("[data-outcome-file=f1]");
      if (!found) throw new Error("no file link");
      return found;
    });
    expect(file.getAttribute("href")).toBe("/api/files/f1");
    expect(file.getAttribute("download")).toBe("report.txt");
    flush(() => fireEvent.click(document.body.querySelector("[data-outcome-page=pg1]")!));
    expect(world.onOpenPage).toHaveBeenCalledWith("pg1", outcomeWithFiles);
  });

  it("opens and saves desktop files through the shell bridge", async () => {
    const openSpaceFile = vi.fn().mockResolvedValue({ ok: true, revealed: true });
    const saveSpaceFileAs = vi.fn().mockResolvedValue({ ok: true });
    (window as Window).nehaDesktop = {
      openSpaces: vi.fn(),
      getSpaceLabel: vi.fn().mockResolvedValue("This computer"),
      localComputerId: vi.fn().mockResolvedValue(null),
      hostedRoot: vi.fn().mockResolvedValue(null),
      openYourSpaces: vi.fn().mockResolvedValue({ ok: true }),
      onSpaceAttention: vi.fn(() => () => {}),
      openSpaceFile,
      saveSpaceFileAs,
    } as unknown as NonNullable<Window["nehaDesktop"]>;
    renderSheet([], {
      boards: [boardFixture()],
      outcomes: [outcome({ task: "t1", files: [{ id: "f1", name: "report.txt" }] })],
    });
    const open = await waitFor(() => {
      const found = document.body.querySelector<HTMLButtonElement>("button[data-outcome-file=f1]");
      if (!found) throw new Error("no desktop open");
      return found;
    });
    flush(() => fireEvent.click(open));
    await waitFor(() => expect(openSpaceFile).toHaveBeenCalledWith("f1", "report.txt"));
    await waitFor(() =>
      expect(document.body.textContent).toContain("Showed the file in the file manager"),
    );
    flush(() => fireEvent.click(document.body.querySelector("[data-outcome-file-save=f1]")!));
    await waitFor(() => expect(saveSpaceFileAs).toHaveBeenCalledWith("f1", "report.txt"));
  });

  it("wraps long titles without wrapping a row in a single button", async () => {
    const longTitle = `Long lesson title ${"with a very long phrase ".repeat(12)}`;
    renderSheet([], {
      boards: [boardFixture()],
      outcomes: [
        outcome({
          task: "t-long",
          title: longTitle,
          state: "failed",
          result_hint: "Still running",
        }),
        outcome({ task: "t-done-long", seq: "11", title: longTitle }),
      ],
    });
    const row = await waitFor(() => {
      const found = document.body.querySelector<HTMLElement>('[data-retry-row="t-long"]');
      if (!found) throw new Error("no long row");
      return found;
    });
    expect(row.tagName).toBe("LI");
    expect(row.textContent).toContain(longTitle);
    expect(row.closest("button")).toBeNull();
    expect(button(row, "Retry")).toBeTruthy();
    expect(button(row, "Open task")).toBeTruthy();
    expect(document.body.querySelector(".dialog__title")?.textContent).toBe("Waiting and progress");
    expect(document.body.querySelector(".dialog__close")).toBeTruthy();
  });

  it("keeps a credential dialog open with its draft and inline error on failure, then settles on retry", async () => {
    let fail = true;
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "vault_submit" || name === "vault_submit_scoped") {
        if (fail) throw new ProtocolError("conflict", "entry changed");
        return { request: args?.request, entry: "e1", run: "r1", user: "u1" };
      }
      return [];
    });
    const request: VaultRequest = {
      request: "v1",
      run: "r1",
      chat: "h1",
      bot: "b1",
      kind: "secret",
      name: "site-api-key",
      label: "Site login",
      purpose: "Sign in to the site.",
      saved: false,
      declined: false,
    };
    const world = renderSheet([credentialEntry(request)], {
      command,
      bots: [
        {
          id: "b1",
          name: "Scout",
          picture: { engine: "vermilion" },
        } as unknown as Bot,
      ],
    });
    const open = await waitFor(() => {
      const found = document.body.querySelector<HTMLButtonElement>(
        'button[aria-label="Open Site login"]',
      );
      if (!found) throw new Error("no credential card");
      return found;
    });
    flush(() => fireEvent.click(open));
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[class~="credential-dialog"]');
      if (!found) throw new Error("no credential dialog");
      return found;
    });
    expect(dialog.querySelector("[data-avatar-engine]")?.getAttribute("data-avatar-engine")).toBe(
      "vermilion",
    );
    const input = dialog.querySelector<HTMLInputElement>('input[name="vault_value"]');
    if (!input) throw new Error("no value input");
    const submit = () => {
      const found = [...dialog.querySelectorAll<HTMLButtonElement>("button")].find(
        (candidate) => candidate.textContent?.trim() === "Save and provide",
      );
      if (!found) throw new Error("no submit button");
      return found;
    };
    flush(() => fireEvent.input(input, { target: { value: "sheet-secret" } }));
    flush(() => fireEvent.click(submit()));
    await waitFor(() =>
      expect(dialog.querySelector('[class~="credential__submit-error"]')).toBeTruthy(),
    );
    expect(input.value).toBe("sheet-secret");
    expect(dialog.isConnected).toBe(true);
    expect(dialog.querySelector('[class~="credential__submit-error"]')?.textContent).toBe(
      "This item changed before your request finished. Refresh and try again.",
    );
    expect(document.querySelectorAll("[role='alert']")).toHaveLength(1);
    expect(document.querySelector("[role='alert']")?.textContent).toBe(
      "This item changed before your request finished. Refresh and try again.",
    );
    expect(world.onChanged).not.toHaveBeenCalled();
    fail = false;
    flush(() => fireEvent.click(submit()));
    await waitFor(() => expect(document.querySelector('[class~="credential-dialog"]')).toBeNull());
    await waitFor(() => expect(world.onChanged).toHaveBeenCalledTimes(1));
  });
});
