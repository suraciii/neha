import { cleanup, fireEvent, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type {
  Approval,
  AttentionEntry,
  Chat,
  Commands,
  Group,
  Message,
  Model,
  Provider,
  TaskView,
  ThreadSummary,
  User,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { shortcutLayerCount } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { mockScrollIntoView } from "@/test/readingLayout";
import { requestGroupView } from "../model/groupView";
import {
  account,
  bot,
  chatModel,
  element,
  firstUse,
  message,
  modelProviders,
  secondUse,
  testGroup,
  threadCommands,
  useChatViewHooks,
  view,
} from "./ChatView.testkit";

useChatViewHooks();

// A Group with, or without, a shared Canvas. A list entry carries no body; it
// names presence instead.
function canvasGroup(canvas?: Group["canvas"], present?: boolean): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
    ...(canvas ? { canvas } : {}),
    ...(present === undefined ? {} : { canvas_present: present }),
  };
}

function canvasOf(
  revision: number,
  content: string,
  author: "user" | "bot" = "user",
): NonNullable<Group["canvas"]> {
  return {
    revision,
    content,
    updated_at: "2026-01-02T09:00:00.000Z",
    updated_by: { kind: author, id: author === "bot" ? "b1" : "u1" },
  };
}

describe("ChatView Group views", () => {
  it("hides the switcher on a quiet Group and marks waiting over unread on Threads", async () => {
    const quiet = view({
      conversationId: "g1",
      group: testGroup(),
      messages: [],
      commands: threadCommands(),
    });
    await waitFor(() =>
      expect(quiet.container.querySelector('[aria-label="Group view"]')).toBeNull(),
    );
    cleanup();

    const root = {
      ...message("Ship it", "user", "2026-01-01T09:00:00.000Z", "m1"),
      chat: "g1",
    };
    const unread = view({
      conversationId: "g1",
      group: testGroup(),
      messages: [root],
      commands: threadCommands(),
      unreadThreads: {
        m1: {
          thread: "m1",
          root_preview: "Ship it",
          reply_count: 1,
          read_seq: "1",
          latest_seq: "2",
          latest_at: "2026-01-01T09:05:00.000Z",
          latest_author: { kind: "bot", id: "b1" },
          latest_preview: "Reply",
          latest_file: false,
          latest_card: false,
          has_mention: false,
        },
      },
    });
    const unreadSwitch = await waitFor(() => {
      const control = unread.container.querySelector<HTMLFieldSetElement>(
        '[aria-label="Group view"]',
      );
      if (!control) throw new Error("no Group view switch");
      return control;
    });
    expect(
      [...unreadSwitch.querySelectorAll("button")].map((button) => button.textContent?.trim()),
    ).toEqual(["Chat", "Threads"]);
    expect(unread.getByRole("button", { name: "Threads — New replies" })).toBeTruthy();
    cleanup();

    const waiting = view({
      conversationId: "g1",
      group: testGroup(),
      messages: [root],
      commands: threadCommands(),
      questions: {
        q1: {
          question: "q1",
          answer: null,
          message: "m1",
          run: "r1",
          chat: "g1",
          bot: "b1",
          acting: "u1",
          step: 1,
          index: 0,
          call: "ask",
          input: { text: "Ship it?", options: ["Yes", "No"] },
          decision: null,
          expired: false,
          expires_at: null,
          closed: false,
          seq: "2",
        },
      },
      attentionEntries: [
        {
          kind: "question",
          question: {
            question: "q1",
            answer: null,
            message: "m1",
            run: "r1",
            chat: "g1",
            bot: "b1",
            acting: "u1",
            step: 1,
            index: 0,
            call: "ask",
            input: { text: "Ship it?", options: ["Yes", "No"] },
            decision: null,
            expired: false,
            expires_at: null,
            closed: false,
            seq: "2",
            direct: true,
            can_answer: true,
            waiting_on: "u1",
          },
          conversation: testGroup(),
          conversationId: "g1",
          bot: "b1",
          botName: "Scout",
          detail: "Ship it?",
          waitingOn: "u1",
        },
      ],
    });
    expect(waiting.getByRole("button", { name: "Threads — Waiting on you" })).toBeTruthy();
  });
});

// The Chat's own commands are unrelated to the Canvas; these answer the reads a
// mounted Group view always makes, and hand the Canvas save/show to the test.
function canvasCommands(
  save: (args: { group: string; expected_revision: number; content: string }) => unknown,
  show: (args: { group: string }) => Group,
): Commands {
  return {
    command: vi.fn(async (name: string, args?: unknown) => {
      if (name === "group_canvas_save") {
        return save(args as { group: string; expected_revision: number; content: string });
      }
      if (name === "group_show") return show(args as { group: string });
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    }),
  } as unknown as Commands;
}

describe("ChatView Group Canvas", () => {
  function openCanvas(screen: ReturnType<typeof view>) {
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(screen.baseElement, "#group-view-canvas")),
    );
  }

  async function canvasBody(screen: ReturnType<typeof view>, text: string) {
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__read")?.textContent).toContain(text),
    );
  }

  function canvasButton(screen: ReturnType<typeof view>, label: string): HTMLButtonElement {
    const found = [
      ...screen.baseElement.querySelectorAll<HTMLButtonElement>(".group-canvas button"),
    ].find((known) => known.textContent === label);
    if (!found) throw new Error(`no ${label} control in the Canvas`);
    return found;
  }

  function closeButton(screen: ReturnType<typeof view>): HTMLButtonElement {
    return element<HTMLButtonElement>(screen.baseElement, ".group-canvas-dialog .dialog__close");
  }

  async function dialogGone(screen: ReturnType<typeof view>) {
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas-dialog")).toBeNull(),
    );
  }

  // Let one resolved or refused command finish its await chain and its DOM
  // update before a test reads the state it left behind.
  async function settle() {
    await new Promise((resolve) => setTimeout(resolve, 0));
    flush();
  }

  it("opens Canvas as a dialog over the conversation and closes back to it", async () => {
    const listed = canvasGroup(undefined, true);
    const full = canvasGroup(canvasOf(2, "# Plan"));
    const show = vi.fn(() => full);
    const screen = view({
      group: listed,
      commands: canvasCommands(() => ({}), show),
    });
    const control = element<HTMLButtonElement>(screen.baseElement, "#group-view-canvas");
    expect(control.getAttribute("aria-haspopup")).toBe("dialog");
    expect(control.getAttribute("aria-expanded")).toBe("false");
    control.focus();
    openCanvas(screen);
    await waitFor(() => expect(screen.baseElement.querySelector(".group-canvas")).toBeTruthy());

    expect(control.getAttribute("aria-expanded")).toBe("true");
    expect(control.classList.contains("chat__canvas-entry--open")).toBe(true);
    expect(element(screen.baseElement, "section.chat").classList.contains("chat--canvas")).toBe(
      false,
    );
    expect(element(screen.baseElement, "#group-stream-panel")).toBeTruthy();
    expect(screen.baseElement.querySelector("form.composer")).toBeTruthy();
    // Read mode is the initial mode: opening a phone sheet must not summon the
    // keyboard by focusing the editor.
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();
    expect(document.activeElement?.classList.contains("group-canvas__textarea")).toBe(false);
    await canvasBody(screen, "Plan");
    expect(show).toHaveBeenCalledWith({ group: "g1" });
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v2");
    expect(element(screen.baseElement, ".group-canvas__updated").textContent).toContain("Mira");

    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);
    expect(control.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => expect(document.activeElement).toBe(control));
    expect(element(screen.baseElement, "#group-stream-panel")).toBeTruthy();
    expect(localStorage.getItem("neha.group_view.g1")).toBeNull();
  });

  it("opens from an external Canvas request without replacing the conversation", async () => {
    const full = canvasGroup(canvasOf(2, "# Plan"));
    requestGroupView("g1", "canvas");
    const screen = view({
      group: canvasGroup(undefined, true),
      commands: canvasCommands(
        () => ({}),
        () => full,
      ),
    });
    await waitFor(() => expect(screen.baseElement.querySelector(".group-canvas")).toBeTruthy());
    await canvasBody(screen, "Plan");
    expect(element(screen.baseElement, "#group-stream-panel")).toBeTruthy();
    expect(screen.baseElement.querySelector("form.composer")).toBeTruthy();
  });

  it("reads the body with group_show and keeps it when a list update has no body", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    let shown = canvasGroup(canvasOf(2, "# Body from read"), true);
    const show = vi.fn(() => shown);
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return show();
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({
      group,
      commands: { command } as unknown as Commands,
    });
    openCanvas(screen);
    await canvasBody(screen, "Body from read");
    expect(show).toHaveBeenCalledTimes(1);

    // A later list refresh still carries no body. It must not blank what the
    // reader already sees, and its unchanged presence asks for no read.
    flush(() => setGroup(canvasGroup(undefined, true)));
    expect(element(screen.baseElement, ".group-canvas__read").textContent).toContain(
      "Body from read",
    );
    expect(screen.baseElement.querySelector(".group-canvas__empty")).toBeNull();
    expect(show).toHaveBeenCalledTimes(1);

    // A list whose presence mark says the Canvas is gone asks for the body
    // again, and the cleared revision replaces the read view.
    shown = canvasGroup(canvasOf(3, ""), false);
    flush(() => setGroup(canvasGroup(undefined, false)));
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__empty")).toBeTruthy(),
    );
    expect(show).toHaveBeenCalledTimes(2);
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v3");
  });

  it("shows a reader the Canvas without an Edit control", async () => {
    const group = canvasGroup(canvasOf(2, "shared notes", "bot"));
    const screen = view({
      account: { ...account, id: "u2", display_name: "Grace" },
      users: [{ id: "u1", display_name: "Mira" } as User],
      bots: [bot],
      group,
      commands: canvasCommands(
        () => ({}),
        () => group,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "shared notes");
    // The writer resolves from the Group's Bots; the reader gets no editor.
    expect(element(screen.baseElement, ".group-canvas__updated").textContent).toContain("Scout");
    expect(screen.baseElement.querySelector(".group-canvas .btn--primary")).toBeNull();
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();
    flush(() => fireEvent.click(element(screen.baseElement, ".group-canvas__read")));
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();
  });

  it("saves the whole text with the revision the reader saw and returns to chat", async () => {
    const before = canvasGroup(canvasOf(2, "# Plan"));
    const after = canvasOf(3, "# Updated");
    const save = vi.fn(() => after);
    const screen = view({
      group: canvasGroup(undefined, true),
      commands: canvasCommands(save, () => before),
    });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(textarea.value).toBe("# Plan");
    flush(() => fireEvent.input(textarea, { target: { value: "# Updated" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    await dialogGone(screen);
    expect(save).toHaveBeenCalledWith({
      group: "g1",
      expected_revision: 2,
      content: "# Updated",
    });
    openCanvas(screen);
    await canvasBody(screen, "Updated");
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v3");
  });

  it("edits an empty Canvas from revision zero", async () => {
    const empty = canvasGroup();
    const save = vi.fn(() => canvasOf(1, "first notes"));
    const screen = view({ group: empty, commands: canvasCommands(save, () => empty) });
    openCanvas(screen);
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__empty")).toBeTruthy(),
    );
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(textarea, { target: { value: "first notes" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    await waitFor(() =>
      expect(save).toHaveBeenCalledWith({
        group: "g1",
        expected_revision: 0,
        content: "first notes",
      }),
    );
  });

  it("opens a cleared Canvas with its revision as the edit base", async () => {
    const cleared = canvasGroup(canvasOf(1, ""), false);
    const save = vi.fn(() => canvasOf(2, "draft"));
    const screen = view({
      group: canvasGroup(undefined, false),
      commands: canvasCommands(save, () => cleared),
    });
    openCanvas(screen);
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__empty")).toBeTruthy(),
    );
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v1");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(textarea.value).toBe("");
    flush(() => fireEvent.input(textarea, { target: { value: "draft" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    await waitFor(() =>
      expect(save).toHaveBeenCalledWith({
        group: "g1",
        expected_revision: 1,
        content: "draft",
      }),
    );
  });

  it("focuses the editor only when the reader chooses to edit", async () => {
    const group = canvasGroup(canvasOf(2, "# Plan"));
    const screen = view({
      group,
      commands: canvasCommands(
        () => ({}),
        () => group,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    expect(document.activeElement?.classList.contains("group-canvas__textarea")).toBe(false);
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    await waitFor(() => expect(document.activeElement).toBe(textarea));
  });

  it("enters the editor by tapping the document body", async () => {
    const group = canvasGroup(canvasOf(2, "# Plan"));
    const screen = view({
      group,
      commands: canvasCommands(
        () => ({}),
        () => group,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    flush(() => fireEvent.click(element(screen.baseElement, ".group-canvas__read")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(textarea.value).toBe("# Plan");
    await waitFor(() => expect(document.activeElement).toBe(textarea));
  });

  it("keeps an unsaved draft across close and reopen and discards it only on request", async () => {
    const group = canvasGroup(canvasOf(2, "# Old"));
    const screen = view({
      group,
      commands: canvasCommands(
        () => ({}),
        () => group,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "Old");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(textarea, { target: { value: "# Not saved" } }));

    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();

    openCanvas(screen);
    const restored = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(restored.value).toBe("# Not saved");
    expect(screen.baseElement.querySelector(".group-canvas__revision")).toBeNull();
    flush(() => fireEvent.click(canvasButton(screen, "Discard changes")));
    await canvasBody(screen, "Old");
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();
  });

  it("advances to a live clear and removes the header dot", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    const full = canvasGroup(canvasOf(1, "# Notes"), true);
    const screen = view({
      group,
      commands: canvasCommands(
        () => ({}),
        () => full,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "Notes");
    expect(element(screen.baseElement, "#group-view-canvas .chat__group-view-dot")).toBeTruthy();

    // A live clear at revision 2: the confirmed Canvas advances at once and
    // the header stops marking it.
    flush(() => setGroup(canvasGroup(canvasOf(2, ""), false)));
    await waitFor(() =>
      expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v2"),
    );
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__empty")).toBeTruthy(),
    );
    expect(screen.baseElement.querySelector("#group-view-canvas .chat__group-view-dot")).toBeNull();
    expect(screen.baseElement.querySelector(".group-canvas__read")).toBeNull();
  });

  it("keeps the text on a conflict and reloads the newer Canvas", async () => {
    const conflict = Object.assign(new Error("stale revision"), {
      code: "conflict",
      message:
        "the Canvas is at (revision 4, updated_by user u2); expected revision 2. Reload the Canvas and retry.",
    });
    const save = vi.fn(() => {
      throw conflict;
    });
    let shown = canvasGroup(canvasOf(2, "# Old"));
    const show = vi.fn(() => shown);
    const screen = view({
      group: canvasGroup(undefined, true),
      commands: canvasCommands(save, show),
    });
    openCanvas(screen);
    await canvasBody(screen, "Old");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(textarea, { target: { value: "# Mine" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__conflict")).toBeTruthy(),
    );
    // The editor and the reader's text stay; the alert names the current
    // revision from the refusal.
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeTruthy();
    expect(
      (screen.baseElement.querySelector(".group-canvas__textarea") as HTMLTextAreaElement).value,
    ).toBe("# Mine");
    expect(element(screen.baseElement, ".group-canvas__conflict").textContent).toContain(
      "Another member saved",
    );
    expect(element(screen.baseElement, ".group-canvas__conflict").textContent).toContain(
      "revision 4",
    );
    shown = canvasGroup(canvasOf(4, "# Fresh"), true);
    flush(() => fireEvent.click(canvasButton(screen, "Reload")));
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull(),
    );
    await canvasBody(screen, "Fresh");
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v4");
  });

  it("keeps the draft when a newer Canvas lands while the save is in flight", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    let shown = canvasGroup(canvasOf(2, "# Old"), true);
    let resolveSave: (value: NonNullable<Group["canvas"]>) => void = () => undefined;
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return shown;
      if (name === "group_canvas_save") {
        return await new Promise<NonNullable<Group["canvas"]>>((resolve) => {
          resolveSave = resolve;
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await canvasBody(screen, "Old");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const textarea = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(textarea, { target: { value: "# Mine" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));

    // A newer save lands while this one is still in flight: revision 3 is
    // confirmed at once, while the draft and its base revision stay separate.
    shown = canvasGroup(canvasOf(3, "# Newer"), true);
    flush(() => setGroup(shown));
    await waitFor(() => expect(shown.canvas?.revision).toBe(3));

    // The older save answers afterwards. It must not pass for the current
    // Canvas; the draft stays and the panel asks the reader to reload.
    resolveSave(canvasOf(2, "# Mine"));
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__conflict")).toBeTruthy(),
    );
    expect(
      (screen.baseElement.querySelector(".group-canvas__textarea") as HTMLTextAreaElement).value,
    ).toBe("# Mine");
    expect(element(screen.baseElement, ".group-canvas__conflict").textContent).toContain(
      "revision 3",
    );
    expect(command).toHaveBeenCalledWith("group_canvas_save", {
      group: "g1",
      expected_revision: 2,
      content: "# Mine",
    });

    flush(() => fireEvent.click(canvasButton(screen, "Reload")));
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull(),
    );
    await canvasBody(screen, "Newer");
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v3");
  });

  it("keeps B's pending save when A's save settles after the reader switches", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    let resolveA: (value: NonNullable<Group["canvas"]>) => void = () => undefined;
    let resolveB: (value: NonNullable<Group["canvas"]>) => void = () => undefined;
    let saveCalls = 0;
    const command = vi.fn(async (name: string, args?: unknown) => {
      if (name === "group_show") {
        const asked = args as { group: string };
        return asked.group === "g1"
          ? canvasGroup(canvasOf(2, "# A body"))
          : canvasGroup(canvasOf(5, "# B body"));
      }
      if (name === "group_canvas_save") {
        saveCalls += 1;
        return await new Promise<NonNullable<Group["canvas"]>>((resolve) => {
          if (saveCalls === 1) resolveA = resolve;
          else resolveB = resolve;
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    requestGroupView("g2", "canvas");
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await canvasBody(screen, "A body");
    const canvasNode = screen.baseElement.querySelector(".group-canvas");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const editor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# A mine" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    expect(command).toHaveBeenCalledWith("group_canvas_save", {
      group: "g1",
      expected_revision: 2,
      content: "# A mine",
    });

    flush(() => setGroup({ ...canvasGroup(canvasOf(5, "# B body")), id: "g2", name: "Other" }));
    await canvasBody(screen, "B body");
    expect(screen.baseElement.querySelector(".group-canvas")).toBe(canvasNode);

    // B starts clean: A's editor, conflict, and error belong to A.
    expect(screen.baseElement.querySelector(".group-canvas__textarea")).toBeNull();
    expect(screen.baseElement.querySelector(".group-canvas__conflict")).toBeNull();
    expect(screen.baseElement.querySelector(".group-canvas__error")).toBeNull();

    // B starts its own save before A answers. A's answer must not replace B's
    // body, show a conflict, or clear B's saving mark.
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const bEditor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(bEditor.value).toBe("# B body");
    flush(() => fireEvent.input(bEditor, { target: { value: "# B mine" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    await waitFor(() => expect(saveCalls).toBe(2));
    expect(
      element<HTMLButtonElement>(screen.baseElement, ".group-canvas__actions .btn--primary")
        .disabled,
    ).toBe(true);

    // A's save carries a revision newer than B's. If the answer were applied
    // to the wrong Group it would replace B's body and revision.
    resolveA(canvasOf(6, "# A saved"));
    await settle();

    const stillB = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(stillB.value).toBe("# B mine");
    expect(screen.baseElement.querySelector(".group-canvas__conflict")).toBeNull();
    expect(
      element<HTMLButtonElement>(screen.baseElement, ".group-canvas__actions .btn--primary")
        .disabled,
    ).toBe(true);

    // B's own answer completes normally with B's revision and Group id, and
    // returns to the conversation.
    resolveB(canvasOf(6, "# B saved"));
    await dialogGone(screen);
    expect(command).toHaveBeenCalledWith("group_canvas_save", {
      group: "g2",
      expected_revision: 5,
      content: "# B mine",
    });
    openCanvas(screen);
    await canvasBody(screen, "B saved");
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v6");
  });

  it("ignores a refused save that lands after the reader switches Groups", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    let rejectSave: (reason: unknown) => void = () => undefined;
    const command = vi.fn(async (name: string, args?: unknown) => {
      if (name === "group_show") {
        const asked = args as { group: string };
        return asked.group === "g1"
          ? canvasGroup(canvasOf(2, "# A body"))
          : canvasGroup(canvasOf(5, "# B body"));
      }
      if (name === "group_canvas_save") {
        return await new Promise<NonNullable<Group["canvas"]>>((_, reject) => {
          rejectSave = reject;
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    requestGroupView("g2", "canvas");
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await canvasBody(screen, "A body");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const editor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# A mine" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));

    flush(() => setGroup({ ...canvasGroup(canvasOf(5, "# B body")), id: "g2", name: "Other" }));
    await canvasBody(screen, "B body");

    // B is already editing when A's refusal lands, so a misplaced banner
    // would be visible in B's editor.
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const bEditor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    expect(bEditor.value).toBe("# B body");

    rejectSave(
      Object.assign(new Error("stale revision"), {
        code: "conflict",
        message:
          "the Canvas is at (revision 4, updated_by user u2); expected revision 2. Reload the Canvas and retry.",
      }),
    );
    await settle();

    // A's refusal is not shown on B, whose body still stands.
    expect(screen.baseElement.querySelector(".group-canvas__conflict")).toBeNull();
    expect(screen.baseElement.querySelector(".group-canvas__error")).toBeNull();
    expect(element(screen.baseElement, ".group-canvas__textarea")).toBe(bEditor);
    expect(
      (screen.baseElement.querySelector(".group-canvas__textarea") as HTMLTextAreaElement).value,
    ).toBe("# B body");
    flush(() => fireEvent.click(canvasButton(screen, "Cancel")));
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v5");
  });

  it("closes while a save is pending without reopening or breaking the chat", async () => {
    const group = canvasGroup(canvasOf(2, "# Plan"));
    let resolveSave: (value: NonNullable<Group["canvas"]>) => void = () => undefined;
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return group;
      if (name === "group_canvas_save") {
        return await new Promise<NonNullable<Group["canvas"]>>((resolve) => {
          resolveSave = resolve;
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const editor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# Late" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);

    // The save answers after the dialog is gone; it must not reopen the card
    // or touch the Chat that remains.
    resolveSave(canvasOf(3, "# Late"));
    await settle();
    expect(screen.baseElement.querySelector(".group-canvas-dialog")).toBeNull();
    expect(element(screen.baseElement, "#group-stream-panel")).toBeTruthy();
  });

  it("ignores a group read that settles after switching groups while closed", async () => {
    const [group, setGroup] = createSignal<Group>(canvasGroup(undefined, true));
    const pending = new Map<string, (value: Group) => void>();
    const command = vi.fn(async (name: string, args?: unknown) => {
      if (name === "group_show") {
        const asked = (args as { group: string }).group;
        return await new Promise<Group>((resolve) => {
          pending.set(asked, resolve);
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await waitFor(() => expect(pending.has("g1")).toBe(true));
    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);

    // Changing Groups while the dialog is closed must still invalidate the
    // read that belonged to the previous Group.
    flush(() => setGroup({ ...canvasGroup(undefined, true), id: "g2", name: "Other" }));
    pending.get("g1")?.(canvasGroup(canvasOf(5, "# A late")));
    await settle();

    openCanvas(screen);
    await waitFor(() => expect(pending.has("g2")).toBe(true));
    pending.get("g2")?.({ ...canvasGroup(canvasOf(1, "# B fresh")), id: "g2", name: "Other" });
    await canvasBody(screen, "B fresh");
    expect(screen.baseElement.querySelector(".group-canvas__read")?.textContent).not.toContain(
      "A late",
    );
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v1");
  });

  it("leaves a reopened dialog open when an earlier save settles", async () => {
    const group = canvasGroup(canvasOf(2, "# Plan"));
    let resolveSave: (value: NonNullable<Group["canvas"]>) => void = () => undefined;
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return group;
      if (name === "group_canvas_save") {
        return await new Promise<NonNullable<Group["canvas"]>>((resolve) => {
          resolveSave = resolve;
        });
      }
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, commands: { command } as unknown as Commands });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    flush(() => fireEvent.click(canvasButton(screen, "Edit")));
    const editor = element<HTMLTextAreaElement>(screen.baseElement, ".group-canvas__textarea");
    flush(() => fireEvent.input(editor, { target: { value: "# Saved" } }));
    flush(() => fireEvent.click(canvasButton(screen, "Save")));
    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);

    // The reader reopens while the save is still in flight. The answer may
    // update the text, but it must not close the dialog they opened again.
    openCanvas(screen);
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas-dialog")).toBeTruthy(),
    );
    resolveSave(canvasOf(3, "# Saved"));
    await settle();
    expect(screen.baseElement.querySelector(".group-canvas-dialog")).toBeTruthy();
    await canvasBody(screen, "Saved");
    expect(element(screen.baseElement, ".group-canvas__revision").textContent).toBe("v3");
  });

  it("closes with the browser Back on a phone without replacing the conversation", async () => {
    history.replaceState({ chat: "h1" }, "");
    const group = canvasGroup(canvasOf(2, "# Plan"));
    const screen = view({
      group,
      mobile: true,
      commands: canvasCommands(
        () => ({}),
        () => group,
      ),
    });
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    expect((history.state as { nehaOverlay?: { kind?: string } } | null)?.nehaOverlay?.kind).toBe(
      "canvas",
    );

    history.back();
    await dialogGone(screen);
    expect((history.state as { nehaOverlay?: unknown } | null)?.nehaOverlay ?? null).toBeNull();
    expect(element(screen.baseElement, "#group-stream-panel")).toBeTruthy();
    history.replaceState({}, "");
  });

  it("closes Canvas without stepping a recorded Thread's history on desktop", async () => {
    history.replaceState({ chat: "h1", nehaOverlay: { kind: "thread", thread: "t1" } }, "");
    const group = canvasGroup(canvasOf(2, "# Plan"));
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return group;
      if (name === "conversation_read") return { messages: [], has_more: false };
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, commands: { command } as unknown as Commands });
    await waitFor(() => expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy());
    const back = vi.spyOn(window.history, "back");
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);
    expect(back).not.toHaveBeenCalled();
    expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy();
    expect((history.state as { nehaOverlay?: { kind?: string } } | null)?.nehaOverlay?.kind).toBe(
      "thread",
    );
    history.replaceState({}, "");
  });

  it("keeps the Thread beneath Canvas across Back and Forward on a phone", async () => {
    history.replaceState({ chat: "h1", nehaOverlay: { kind: "thread", thread: "t1" } }, "");
    const group = canvasGroup(canvasOf(2, "# Plan"));
    const command = vi.fn(async (name: string) => {
      if (name === "group_show") return group;
      if (name === "conversation_read") return { messages: [], has_more: false };
      if (name === "group_threads_list" || name === "task_list") return [];
      if (name === "quota_status") return null;
      return undefined;
    });
    const screen = view({ group, mobile: true, commands: { command } as unknown as Commands });
    await waitFor(() => expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy());
    openCanvas(screen);
    await canvasBody(screen, "Plan");
    expect((history.state as { nehaOverlay?: { kind?: string } } | null)?.nehaOverlay?.kind).toBe(
      "canvas",
    );

    history.back();
    await dialogGone(screen);
    expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy();
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "thread", thread: "t1" });

    history.forward();
    await waitFor(() =>
      expect(screen.baseElement.querySelector(".group-canvas-dialog")).toBeTruthy(),
    );
    await canvasBody(screen, "Plan");
    expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy();
    expect((history.state as { nehaOverlay?: { kind?: string } } | null)?.nehaOverlay?.kind).toBe(
      "canvas",
    );

    flush(() => fireEvent.click(closeButton(screen)));
    await dialogGone(screen);
    expect(screen.baseElement.querySelector(".thread-view")).toBeTruthy();
    history.replaceState({}, "");
  });
});

// A Page a search result or another surface asked this conversation to open.

describe("ChatView phone Group composer", () => {
  const group: Group = {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
    status: "idle",
    active_runs: [],
  };
  const voiceCommands = {
    command: vi.fn(async () => ({})),
    supportsVoiceInput: () => true,
    supportsVoiceSession: () => false,
  } as unknown as Commands;

  it("ends an empty phone Group composer at the microphone and swaps it for send when a draft exists", async () => {
    stubMatchMedia({ width: 390 });
    const screen = view({
      conversationId: "g1",
      group,
      bots: [bot],
      commands: voiceCommands,
      messages: [message("root", "user", "2026-01-01T09:00:00.000Z", "root")],
    });
    const form = () => {
      const found = screen.container.querySelector<HTMLFormElement>("form");
      if (!found) throw new Error("no composer form");
      return found;
    };
    expect(form().classList.contains("composer--group")).toBe(true);
    expect(screen.queryByRole("button", { name: "Send Message" })).toBeNull();
    expect(screen.getByRole("button", { name: "Dictate · Voice input" })).toBeTruthy();

    const input = screen.getByRole("combobox");
    flush(() => fireEvent.input(input, { target: { value: "Short draft" } }));
    expect(screen.queryByRole("button", { name: "Dictate · Voice input" })).toBeNull();
    expect(screen.getByRole("button", { name: "Send Message" })).toBeTruthy();
    expect(form().classList.contains("composer--composed")).toBe(false);

    // Typing @ alone opens the mention list; there is no separate @ button.
    expect(screen.queryByRole("button", { name: "Mention a Member or Bot" })).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const mention = screen
      .getAllByRole("option")
      .find((candidate) => candidate.textContent?.includes("Scout"));
    if (!mention) throw new Error("no Scout mention in the phone Group composer");
    flush(() => fireEvent.click(mention));
    expect(input).toHaveProperty("value", "@Scout ");
  });

  it("keeps the Group draft on the compact pill until a newline or a wrap needs its own row", async () => {
    stubMatchMedia({ width: 390, queries: { "(max-width: 560px)": true } });
    const screen = view({
      conversationId: "g1",
      group,
      bots: [bot],
      commands: voiceCommands,
      messages: [message("root", "user", "2026-01-01T09:00:00.000Z", "root")],
    });
    const form = () => {
      const found = screen.container.querySelector<HTMLFormElement>("form");
      if (!found) throw new Error("no composer form");
      return found;
    };
    const input = screen.getByRole("combobox");
    flush(() => fireEvent.input(input, { target: { value: "One short line" } }));
    await waitFor(() => expect(form().classList.contains("composer--composed")).toBe(false));
    expect(form().classList.contains("composer--multiline")).toBe(false);

    flush(() => fireEvent.input(input, { target: { value: "First line\nSecond line" } }));
    await waitFor(() => expect(form().classList.contains("composer--multiline")).toBe(true));
    expect(form().classList.contains("composer--composed")).toBe(true);
  });

  it("expands a long Group draft up to the 900px Group phone breakpoint", async () => {
    stubMatchMedia({ width: 700 });
    const screen = view({
      conversationId: "g1",
      group,
      bots: [bot],
      commands: voiceCommands,
      messages: [message("root", "user", "2026-01-01T09:00:00.000Z", "root")],
    });
    const form = () => {
      const found = screen.container.querySelector<HTMLFormElement>("form");
      if (!found) throw new Error("no composer form");
      return found;
    };
    const input = screen.getByRole("combobox");
    flush(() => fireEvent.input(input, { target: { value: "First line\nSecond line" } }));
    await waitFor(() => expect(form().classList.contains("composer--multiline")).toBe(true));
    expect(form().classList.contains("composer--composed")).toBe(true);
  });
});

describe("ChatView Group credit banners and inline Unavailable deduplication", () => {
  const zeroCredit = {
    granted_micro_usd: 0,
    spent_micro_usd: 0,
    compute_spent_micro_usd: 0,
    model_spent_micro_usd: 0,
    remaining_micro_usd: 0,
    low_credit: false,
    exhausted: true,
    suspended: false,
    global_paused: false,
  };

  const depProvider: Provider = {
    id: "dep",
    protocol: "openai_responses",
    base_url: "https://dep.example/v1",
    vendor: null,
    scope: "deployment",
  };

  const freeDepModel: Model = {
    ...chatModel("dm-free", "Mini Free", true),
    provider: "dep",
    scope: "deployment",
    pricing: { input: 0, output: 0 },
  };

  const paidDepModel: Model = {
    ...chatModel("dm-paid", "Pro Paid", false),
    provider: "dep",
    scope: "deployment",
    pricing: { input: 2_500_000, output: 10_000_000 },
  };

  const spaceModel: Model = {
    ...chatModel("sm-1", "Space GPT", true),
    provider: "p1",
    scope: "space",
  };

  function quotaCommands(deploymentCredit: typeof zeroCredit): Commands {
    return {
      command: vi.fn(async (name: string) => {
        if (name === "quota_status") {
          return {
            member: {
              month_key: "2026-12",
              spent_micro_usd: 0,
              limit_micro_usd: null,
              mode: "default",
              resets_at: "2027-01-01T00:00:00Z",
              low_quota: false,
              exhausted: false,
            },
            allow_personal_providers: true,
            deployment_credit: deploymentCredit,
          };
        }
        if (name === "group_threads_list" || name === "task_list") return [];
        return {};
      }),
    } as unknown as Commands;
  }

  it("stays quiet in a Group Chat at 0 credits when Group Bots resolve to a Free Deployment Model", async () => {
    const screen = view({
      conversationId: "g1",
      bot: () => null,
      group: testGroup(),
      bots: [{ ...bot, model: null }],
      providers: [depProvider],
      models: [freeDepModel, paidDepModel],
      commands: quotaCommands(zeroCredit),
    });
    await Promise.resolve();
    flush();
    expect(screen.container.querySelector(".chat__quota-banner")).toBeNull();
  });

  it("stays quiet in a Group Chat on a BYOK Space Provider even when Deployment Models exist", async () => {
    const screen = view({
      conversationId: "g1",
      bot: () => null,
      group: testGroup(),
      bots: [{ ...bot, model: null }],
      providers: [...modelProviders, depProvider],
      models: [spaceModel, { ...freeDepModel, is_default: false }, paidDepModel],
      commands: quotaCommands({ ...zeroCredit, global_paused: true }),
    });
    await Promise.resolve();
    flush();
    expect(screen.container.querySelector(".chat__quota-banner")).toBeNull();
  });

  it("shows the Deployment banner in a Group Chat when a Group Bot is pinned to a blocked paid Deployment Model", async () => {
    const screen = view({
      conversationId: "g1",
      bot: () => null,
      group: testGroup(),
      bots: [{ ...bot, model: "dm-paid" }],
      providers: [depProvider],
      models: [freeDepModel, paidDepModel],
      commands: quotaCommands(zeroCredit),
    });
    await waitFor(() =>
      expect(screen.container.querySelector(".chat__quota-banner")?.textContent).toContain(
        t("chat.quotaBanner.creditUnfundedAdmin"),
      ),
    );
  });

  it("suppresses the duplicate inline Unavailable card while the top quota banner is shown and reveals it on dismiss", async () => {
    const paidDefault: Model = { ...paidDepModel, is_default: true };
    const screen = view({
      bot: { ...bot, model: "dm-paid" },
      providers: [depProvider],
      models: [paidDefault],
      messages: [message("m1", "user", "2026-01-01T00:00:00.000Z", "Hello")],
      billingUrl: "https://neha.example/console/billing",
      onOpenModelsSettings: vi.fn(),
      commands: quotaCommands(zeroCredit),
    });

    await waitFor(() => expect(screen.container.querySelector(".chat__quota-banner")).toBeTruthy());
    // While the top quota banner is visible, the inline Unavailable card stays suppressed.
    expect(screen.container.querySelector('[data-chat-onboarding="model_unavailable"]')).toBeNull();

    // Dismissing the top banner reveals the inline Unavailable card as the single fallback voice.
    flush(() =>
      fireEvent.click(screen.getByRole("button", { name: t("chat.quotaBanner.dismiss") })),
    );
    await waitFor(() =>
      expect(
        screen.container.querySelector('[data-chat-onboarding="model_unavailable"]'),
      ).toBeTruthy(),
    );
    expect(screen.getByRole("button", { name: t("chat.onboarding.openModels") })).toBeTruthy();
    expect(screen.getByRole("link", { name: t("chat.quotaBanner.openBilling") })).toBeTruthy();
  });
});

describe("ChatView waiting jump capsule", () => {
  class TestIntersectionObserver implements IntersectionObserver {
    static all: TestIntersectionObserver[] = [];
    readonly root: Element | Document | null;
    readonly rootMargin = "0px";
    readonly scrollMargin = "0px";
    readonly thresholds = [0];
    readonly elements = new Set<Element>();
    private readonly callback: IntersectionObserverCallback;

    constructor(callback: IntersectionObserverCallback, options?: IntersectionObserverInit) {
      this.callback = callback;
      this.root = options?.root ?? null;
      TestIntersectionObserver.all.push(this);
    }

    observe(element: Element) {
      this.elements.add(element);
    }

    unobserve(element: Element) {
      this.elements.delete(element);
    }

    disconnect() {
      this.elements.clear();
    }

    takeRecords() {
      return [];
    }

    trigger(intersecting: boolean, ratio: number) {
      const entries = [...this.elements].map(
        (target) =>
          ({
            target,
            isIntersecting: intersecting,
            intersectionRatio: ratio,
            rootBounds: { width: 600, height: 400 },
            boundingClientRect: { width: 500, height: 120 },
          }) as unknown as IntersectionObserverEntry,
      );
      this.callback(entries, this);
    }
  }

  function approvalEntry(approval: Approval, conversation: Group | Chat): AttentionEntry {
    return {
      kind: "approval",
      approval,
      conversation,
      conversationId: conversation.id,
      bot: approval.bot,
      botName: "Scout",
      detail: "Shell command",
      waitingOn: "u1",
    };
  }

  it("hides while the card is fully on screen and jumps to its container without deciding", async () => {
    TestIntersectionObserver.all = [];
    vi.stubGlobal("IntersectionObserver", TestIntersectionObserver);
    const onDecide = vi.fn();
    const screen = view({
      status: "waiting",
      approvals: [firstUse],
      attentionEntries: [approvalEntry(firstUse, { id: "h1" } as Chat)],
      onDecide,
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-wait-card="a1"]')).toBeTruthy(),
    );
    expect(screen.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    const card = screen.container.querySelector<HTMLElement>('[data-wait-card="a1"]')!;
    const observer = await waitFor(() => {
      const found = TestIntersectionObserver.all.find((known) => known.elements.has(card));
      if (!found) throw new Error("no wait visibility observer");
      return found;
    });

    flush(() => observer.trigger(true, 1));
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Approval needed" })).toBeNull(),
    );
    flush(() => observer.trigger(true, 0.5));
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Approval needed" })).toBeTruthy(),
    );

    const scrolled: Element[] = [];
    const restore = mockScrollIntoView((target) => scrolled.push(target));
    try {
      flush(() => fireEvent.click(screen.getByRole("button", { name: "Approval needed" })));
      await waitFor(() => expect(document.activeElement?.getAttribute("data-approval")).toBe("a1"));
      expect(scrolled.map((target) => target.getAttribute("data-approval"))).toContain("a1");
      expect(onDecide).not.toHaveBeenCalled();
    } finally {
      restore();
    }
  });

  it("opens the target Thread and focuses its card container", async () => {
    const restoreScroll = mockScrollIntoView();
    try {
      const onDecide = vi.fn();
      const approval: Approval = {
        ...firstUse,
        approval: "a-thread",
        chat: "g1",
        thread: "t1",
        acting: "u1",
      };
      const root = { ...message("Root", "user", "2026-01-01T00:00:00.000Z", "m1"), chat: "g1" };
      const screen = view({
        conversationId: "g1",
        group: testGroup(),
        messages: [root],
        commands: threadCommands(),
        groupApprovals: [approval],
        attentionEntries: [approvalEntry(approval, testGroup())],
        onDecide,
      });
      const jump = await waitFor(() => screen.getByRole("button", { name: "1 more pending" }));
      flush(() => fireEvent.click(jump));
      await waitFor(() => expect(screen.container.querySelector(".thread-view")).toBeTruthy());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-approval")).toBe("a-thread"),
      );
      expect(document.activeElement?.closest("#thread-pane")).toBeTruthy();
      expect(onDecide).not.toHaveBeenCalled();
    } finally {
      restoreScroll();
    }
  });

  it("opens a background approval's Thread when only the Thread summary maps its Run", async () => {
    const restoreScroll = mockScrollIntoView();
    try {
      const group = testGroup();
      const root: Message = {
        ...message("Kickoff notes", "user", "2026-01-01T09:00:00.000Z", "t1"),
        chat: "g1",
      };
      const summary: ThreadSummary = {
        thread: {
          id: "t1",
          chat: "g1",
          author: root.author,
          preview: "Kickoff notes",
          created: root.at,
          created_seq: root.seq,
          reply_count: 1,
          participants: [root.author],
          last_activity: root.at,
          last_activity_seq: root.seq,
        },
        status: "working",
        background: [{ subagent: "s1", title: "Research", status: "running", run: "r-bg" }],
      };
      const approval: Approval = {
        ...firstUse,
        approval: "a-bg",
        chat: "g1",
        run: "r-bg",
        acting: "u1",
      };
      const commands = {
        command: vi.fn(async (name: string) => {
          if (name === "group_threads_list") return [summary];
          if (name === "task_list") return [];
          if (name === "conversation_read") return { messages: [], has_more: false };
          if (name === "background_process_list") return { sessions: [] };
          if (name === "quota_status") return null;
          if (name === "group_show") return group;
          return {};
        }),
      } as unknown as Commands;
      const onDecide = vi.fn();
      const screen = view({
        conversationId: "g1",
        group,
        messages: [root],
        commands,
        groupApprovals: [approval],
        attentionEntries: [approvalEntry(approval, group)],
        onDecide,
      });
      // The root bar proves the Thread summary read has landed before the jump.
      await waitFor(() =>
        expect(screen.getByRole("button", { name: /Open Thread: Kickoff notes/ })).toBeTruthy(),
      );
      const jump = await waitFor(() => screen.getByRole("button", { name: "1 more pending" }));
      flush(() => fireEvent.click(jump));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-approval")).toBe("a-bg"),
      );
      expect(document.activeElement?.closest("#thread-pane")).toBeTruthy();
      expect(onDecide).not.toHaveBeenCalled();
    } finally {
      restoreScroll();
    }
  });

  it("jumps back to the first of stacked private-Chat approvals", async () => {
    const restoreScroll = mockScrollIntoView();
    try {
      const screen = view({
        status: "waiting",
        approvals: [firstUse, secondUse],
        attentionEntries: [
          approvalEntry(firstUse, { id: "h1" } as Chat),
          approvalEntry(secondUse, { id: "h1" } as Chat),
        ],
      });
      await waitFor(() =>
        expect(screen.container.querySelector('[data-wait-card="a1"]')).toBeTruthy(),
      );
      flush(() => fireEvent.click(screen.getByRole("button", { name: "Next approval" })));
      await waitFor(() =>
        expect(screen.container.querySelector('[data-wait-card="a2"]')).toBeTruthy(),
      );
      const jump = await waitFor(() => screen.getByRole("button", { name: "2 pending" }));
      flush(() => fireEvent.click(jump));
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-wait-card")).toBe("a1"),
      );
      expect(screen.container.querySelector('[data-wait-card="a1"]')).toBeTruthy();
    } finally {
      restoreScroll();
    }
  });

  it("shares one phone slot between off-screen L1 and unread Threads", async () => {
    TestIntersectionObserver.all = [];
    vi.stubGlobal("IntersectionObserver", TestIntersectionObserver);
    stubMatchMedia({ width: 390 });
    const approval: Approval = { ...firstUse, chat: "g1", acting: "u1" };
    const root = { ...message("Root", "user", "2026-01-01T00:00:00.000Z", "m1"), chat: "g1" };
    const screen = view({
      mobile: true,
      conversationId: "g1",
      group: testGroup(),
      messages: [root],
      commands: threadCommands(),
      groupApprovals: [approval],
      attentionEntries: [approvalEntry(approval, testGroup())],
      unreadThreads: {
        "t-unread": {
          thread: "t-unread",
          root_preview: "Other topic",
          reply_count: 1,
          read_seq: "1",
          latest_seq: "2",
          latest_at: "2026-01-01T00:05:00.000Z",
          latest_author: { kind: "bot", id: "b1" },
          latest_preview: "Reply",
          latest_file: false,
          latest_card: false,
          has_mention: false,
        },
      },
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-offscreen-wait="true"]')).toBeTruthy(),
    );
    expect(screen.container.querySelector('[data-offscreen-unread-threads="true"]')).toBeNull();
    expect(
      screen.container.querySelectorAll("[data-offscreen-wait], [data-offscreen-unread-threads]"),
    ).toHaveLength(1);
    expect(screen.container.querySelector('[data-offscreen-wait="true"]')?.textContent).toContain(
      "1 more pending",
    );
    const card = screen.container.querySelector<HTMLElement>('[data-wait-card="a1"]')!;
    const observer = TestIntersectionObserver.all.find((known) => known.elements.has(card));
    if (!observer) throw new Error("no wait visibility observer");
    flush(() => observer.trigger(true, 1));
    await waitFor(() =>
      expect(screen.container.querySelector('[data-offscreen-unread-threads="true"]')).toBeTruthy(),
    );
    expect(screen.container.querySelector('[data-offscreen-wait="true"]')).toBeNull();
    expect(
      screen.container.querySelectorAll("[data-offscreen-wait], [data-offscreen-unread-threads]"),
    ).toHaveLength(1);
  });

  it("localizes an off-screen unread Thread preview that is a failure sentence", async () => {
    const raw = "I could not answer: the Provider cut the reply at its output limit";
    const unread = (preview: string) => ({
      "t-unread": {
        thread: "t-unread",
        root_preview: preview,
        reply_count: 1,
        read_seq: "1",
        latest_seq: "2",
        latest_at: "2026-01-01T00:05:00.000Z",
        latest_author: { kind: "bot" as const, id: "b1" },
        latest_preview: "Reply",
        latest_file: false,
        latest_card: false,
        has_mention: false,
      },
    });
    flush(() => setLocale("zh-CN"));
    try {
      const failed = view({
        mobile: true,
        conversationId: "g1",
        group: testGroup(),
        messages: [],
        commands: threadCommands(),
        unreadThreads: unread(raw),
      });
      const bar = await waitFor(() => {
        const found = failed.container.querySelector<HTMLElement>(
          '[data-offscreen-unread-threads="true"]',
        );
        if (!found) throw new Error("no off-screen unread bar");
        return found;
      });
      expect(bar.textContent).toContain(t("chat.failure.truncated"));
      expect(bar.textContent).not.toContain("Provider cut");
      failed.unmount();

      const normal = view({
        mobile: true,
        conversationId: "g1",
        group: testGroup(),
        messages: [],
        commands: threadCommands(),
        unreadThreads: unread("Normal topic"),
      });
      const normalBar = await waitFor(() => {
        const found = normal.container.querySelector<HTMLElement>(
          '[data-offscreen-unread-threads="true"]',
        );
        if (!found) throw new Error("no off-screen unread bar");
        return found;
      });
      expect(normalBar.textContent).toContain("Normal topic");
    } finally {
      flush(() => setLocale("en-US"));
    }
  });

  it("uses the Owner/Admin quota copy in an off-screen unread Thread preview", async () => {
    const raw =
      "I could not answer: your monthly Space Model spending limit is reached ($1.00 / $2.00, resets 2026-12-01); ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model";
    const unread = {
      "t-unread": {
        thread: "t-unread",
        root_preview: raw,
        reply_count: 1,
        read_seq: "1",
        latest_seq: "2",
        latest_at: "2026-01-01T00:05:00.000Z",
        latest_author: { kind: "bot" as const, id: "b1" },
        latest_preview: "Reply",
        latest_file: false,
        latest_card: false,
        has_mention: false,
      },
    };
    flush(() => setLocale("zh-CN"));
    try {
      const owner = view({
        mobile: true,
        conversationId: "g1",
        group: testGroup(),
        account: { ...account, role: "owner", is_admin: true },
        messages: [],
        commands: threadCommands(),
        unreadThreads: unread,
      });
      const ownerBar = await waitFor(() => {
        const found = owner.container.querySelector<HTMLElement>(
          '[data-offscreen-unread-threads="true"]',
        );
        if (!found) throw new Error("no off-screen unread bar");
        return found;
      });
      expect(ownerBar.textContent).toContain(t("chat.failure.quota.member_limit_admin"));
      expect(ownerBar.textContent).not.toContain("联系 Space 管理员");
      owner.unmount();

      const member = view({
        mobile: true,
        conversationId: "g1",
        group: testGroup(),
        account: { ...account, role: "member", is_admin: false },
        messages: [],
        commands: threadCommands(),
        unreadThreads: unread,
      });
      const memberBar = await waitFor(() => {
        const found = member.container.querySelector<HTMLElement>(
          '[data-offscreen-unread-threads="true"]',
        );
        if (!found) throw new Error("no off-screen unread bar");
        return found;
      });
      expect(memberBar.textContent).toContain(t("chat.failure.quota.member_limit"));
      member.unmount();
    } finally {
      flush(() => setLocale("en-US"));
    }
  });

  it("opens a Group approval's source Thread from its card and focuses the card there", async () => {
    const restoreScroll = mockScrollIntoView();
    try {
      const group = testGroup();
      const root: Message = {
        ...message("Kickoff notes", "user", "2026-01-01T09:00:00.000Z", "t1"),
        chat: "g1",
      };
      const summary: ThreadSummary = {
        thread: {
          id: "t1",
          chat: "g1",
          author: root.author,
          preview: "Kickoff notes",
          created: root.at,
          created_seq: root.seq,
          reply_count: 1,
          participants: [root.author],
          last_activity: root.at,
          last_activity_seq: root.seq,
        },
        status: "idle",
      };
      const task: TaskView = {
        task: "tk1",
        group: "g1",
        root_message: "t1",
        thread: "t1",
        title: "Ship launch",
        owner: "u1",
        assignee: "b1",
        tags: [],
        needs: [],
        state: "in_progress",
        active_run: null,
        claimed_by: "b1",
        created: root.at,
        changed_seq: "1",
      };
      const approval: Approval = {
        ...firstUse,
        approval: "a-source",
        chat: "g1",
        thread: "t1",
        acting: "u1",
      };
      const commands = {
        command: vi.fn(async (name: string) => {
          if (name === "task_list") return [task];
          if (name === "group_threads_list") return [summary];
          if (name === "conversation_read") return { messages: [root], has_more: false };
          if (name === "background_process_list") return { sessions: [] };
          if (name === "quota_status") return null;
          if (name === "group_show") return group;
          return {};
        }),
      } as unknown as Commands;
      const onDecide = vi.fn();
      const screen = view({
        conversationId: "g1",
        group,
        messages: [root],
        commands,
        groupApprovals: [approval],
        attentionEntries: [approvalEntry(approval, group)],
        onDecide,
      });
      const link = await waitFor(() =>
        screen.getByRole("button", { name: "Open source Thread: Ship launch" }),
      );
      expect(link.textContent).toBe("From Thread: Ship launch");
      flush(() => fireEvent.click(link));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-wait-card")).toBe("a-source"),
      );
      expect(document.activeElement?.closest("#thread-pane")).toBeTruthy();
      const pane = await waitFor(() => {
        const found = screen.container.querySelector<HTMLElement>("#thread-pane");
        if (!found) throw new Error("no thread pane");
        return found;
      });
      expect(
        [...pane.querySelectorAll("button")].some((button) =>
          (button.getAttribute("aria-label") ?? "").startsWith("Open source Thread:"),
        ),
      ).toBe(false);
      expect(onDecide).not.toHaveBeenCalled();

      // The same Thread stays mounted when its source row is used again; the
      // focus request only moves focus back to the card.
      (document.activeElement as HTMLElement | null)?.blur();
      flush(() => fireEvent.click(link));
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-wait-card")).toBe("a-source"),
      );
      expect(screen.container.querySelector("#thread-pane")).toBe(pane);
    } finally {
      restoreScroll();
    }
  });
});

describe("Group Board reading surface", () => {
  it("puts filter in the view band and create in the current-group bar, filters through a sheet, and restores the task row on return", async () => {
    const media = stubMatchMedia({ width: 390 });
    const group = testGroup();
    const root: Message = {
      ...message("Ship the launch", "user", "2026-01-01T09:00:00.000Z", "m1"),
      chat: "g1",
    };
    const task: TaskView = {
      task: "tk1",
      group: "g1",
      root_message: "m1",
      thread: "m1",
      title: "Ship the launch",
      owner: "u1",
      assignee: "b1",
      tags: ["design", "release"],
      needs: [],
      state: "in_progress",
      active_run: null,
      claimed_by: "b1",
      created: "2026-01-01T09:00:00.000Z",
      changed_seq: "1",
    };
    const thread: ThreadSummary = {
      thread: {
        id: "m1",
        chat: "g1",
        author: root.author,
        preview: root.text,
        created: root.at,
        created_seq: root.seq,
        reply_count: 1,
        latest: {
          author: { kind: "bot", id: "b1" },
          preview: "Latest reply",
          at: root.at,
          seq: "r1",
        },
        participants: [root.author, { kind: "bot", id: "b1" }],
        last_activity: root.at,
        last_activity_seq: "r1",
      },
      status: "idle",
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "task_list") return [task];
        if (name === "group_threads_list") return [thread];
        if (name === "conversation_read") return { messages: [root], has_more: false };
        if (name === "background_process_list") return { sessions: [] };
        if (name === "quota_status") return null;
        if (name === "group_show") return group;
        return {};
      }),
    } as unknown as Commands;
    requestGroupView("g1", "board");
    const screen = view({
      conversationId: "g1",
      group,
      messages: [root],
      commands,
      mobile: true,
    });
    await waitFor(() => expect(screen.container.querySelector("#group-board-panel")).toBeTruthy());
    expect(screen.container.querySelector('[class~="chat__group-board-bar"]')).toBeNull();
    await waitFor(() => expect(screen.container.querySelector("[data-current]")).toBeTruthy());
    const current = screen.container.querySelector<HTMLElement>("[data-current]");
    const filterButton = screen.getByRole("button", { name: "Filter" });
    const createButton = screen.getByRole("button", { name: /Create Task/ });
    expect(filterButton).toBeTruthy();
    expect(createButton?.textContent).toContain("Create Task");
    expect(
      screen.container.querySelector("[data-group-views-actions]")?.contains(filterButton),
    ).toBe(true);
    expect(within(current!).queryByRole("button", { name: "Filter" })).toBeNull();
    expect(current?.contains(createButton)).toBe(true);
    expect(current?.querySelector("button[aria-haspopup='menu']")).toBeTruthy();

    flush(() => fireEvent.click(filterButton!));
    const sheet = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("no board filter sheet");
      return found;
    });
    expect(sheet.textContent).toContain("Filter");
    expect(sheet.textContent).toContain("Assigned to");
    const design = [...sheet.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === "design",
    );
    if (!design) throw new Error("no design tag chip");
    flush(() => fireEvent.click(design));
    const apply = [...sheet.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === "Apply filters",
    );
    if (!apply) throw new Error("no apply filters button");
    flush(() => fireEvent.click(apply));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    expect(filterButton?.getAttribute("aria-label")).toBe("Filtered");
    expect(filterButton?.getAttribute("data-filter-active")).toBe("true");
    const filterInfo = await waitFor(() => {
      const found = screen.container.querySelector<HTMLElement>("[data-board-filter-info]");
      if (!found) throw new Error("no active filter row");
      return found;
    });
    expect(filterInfo.textContent).toContain("design");
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Clear filters" })));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-board-filter-info]")).toBeNull(),
    );
    expect(filterButton?.getAttribute("aria-label")).toBe("Filter");
    const card = await waitFor(() => {
      const found = screen.container.querySelector<HTMLButtonElement>('[data-task="tk1"]');
      if (!found) throw new Error("no task card");
      return found;
    });
    expect(card.textContent).toContain("Ship the launch");
    expect(card.querySelector("[data-task-menu]")).toBeNull();

    flush(() => fireEvent.click(card));
    await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
    const back = screen.getByRole("button", { name: "Back to Board" });
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeNull());
    await waitFor(() => expect(document.activeElement?.getAttribute("data-task")).toBe("tk1"));

    media.setWidth(1024);
    await waitFor(() => expect(screen.container.querySelector("[data-group-views]")).toBeNull());
    await waitFor(() =>
      expect(
        screen.container
          .querySelector("header")
          ?.contains(screen.getByRole("button", { name: "Filter" })),
      ).toBe(true),
    );
  });

  function groupBoardCommands(
    threads: ThreadSummary[],
    tasks: TaskView[],
    messages: Message[] = [],
  ) {
    return {
      command: vi.fn(async (name: string) => {
        if (name === "task_list") return tasks;
        if (name === "group_threads_list") return threads;
        if (name === "conversation_read") return { messages, has_more: false };
        if (name === "background_process_list") return { sessions: [] };
        if (name === "quota_status") return null;
        if (name === "group_show") return testGroup();
        return {};
      }),
    } as unknown as Commands;
  }

  function waitingApprovalEntry(approval: Approval): AttentionEntry {
    const group = testGroup();
    return {
      kind: "approval",
      approval,
      conversation: group,
      conversationId: group.id,
      bot: approval.bot,
      botName: "Scout",
      detail: "Shell command",
      waitingOn: "u1",
    };
  }

  function boardTask(thread: string, state: TaskView["state"] = "in_progress"): TaskView {
    return {
      task: `tk-${thread}`,
      group: "g1",
      root_message: thread,
      thread,
      title: "Ship the launch",
      owner: "u1",
      assignee: "b1",
      tags: [],
      needs: [],
      state,
      active_run: null,
      claimed_by: "b1",
      created: "2026-01-01T09:00:00.000Z",
      changed_seq: "1",
    };
  }

  function threadSummary(thread: string, preview: string, root: Message): ThreadSummary {
    return {
      thread: {
        id: thread,
        chat: "g1",
        author: root.author,
        preview,
        created: root.at,
        created_seq: root.seq,
        reply_count: 1,
        participants: [root.author],
        last_activity: root.at,
        last_activity_seq: root.seq,
      },
      status: "idle",
    };
  }

  it("closes an open Board Thread when switching views without stealing focus back to a list row", async () => {
    const group = testGroup();
    const root: Message = {
      ...message("Ship the launch", "user", "2026-01-01T09:00:00.000Z", "m1"),
      chat: "g1",
    };
    const thread = threadSummary("t1", "Ship the launch", root);
    requestGroupView("g1", "board");
    const screen = view({
      conversationId: "g1",
      group,
      messages: [root],
      commands: groupBoardCommands([thread], [boardTask("m1")], [root]),
    });
    const card = await waitFor(() => {
      const found = screen.container.querySelector<HTMLButtonElement>('[data-task="tk-m1"]');
      if (!found) throw new Error("no board task card");
      return found;
    });
    flush(() => fireEvent.click(card));
    await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
    const threadsSwitch = screen.getByRole("button", { name: /Threads/ });
    flush(() => fireEvent.click(threadsSwitch));
    await waitFor(() =>
      expect(screen.container.querySelector("#group-threads-panel")).toBeTruthy(),
    );
    await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeNull());
    await waitFor(() =>
      expect(screen.container.querySelector('[data-thread-id="t1"]')).toBeTruthy(),
    );
    await waitFor(() => expect(document.activeElement?.getAttribute("data-thread-id")).toBeNull());
    expect(document.activeElement?.closest("#group-threads-panel")).toBeNull();
  });

  it("focuses a Board task's waiting approval card when opened from the Board", async () => {
    const restoreScroll = mockScrollIntoView();
    try {
      const group = testGroup();
      const root: Message = {
        ...message("Ship the launch", "user", "2026-01-01T09:00:00.000Z", "m1"),
        chat: "g1",
      };
      const approval: Approval = {
        ...firstUse,
        approval: "a-board",
        chat: "g1",
        thread: "m1",
        acting: "u1",
      };
      const onDecide = vi.fn();
      requestGroupView("g1", "board");
      const screen = view({
        conversationId: "g1",
        group,
        messages: [root],
        commands: groupBoardCommands([], [boardTask("m1")], [root]),
        groupApprovals: [approval],
        attentionEntries: [waitingApprovalEntry(approval)],
        onDecide,
      });
      const card = await waitFor(() => {
        const found = screen.container.querySelector<HTMLButtonElement>('[data-task="tk-m1"]');
        if (!found) throw new Error("no board task card");
        return found;
      });
      flush(() => fireEvent.click(card));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-wait-card")).toBe("a-board"),
      );
      expect(document.activeElement?.closest("#thread-pane")).toBeTruthy();
      expect(onDecide).not.toHaveBeenCalled();
    } finally {
      restoreScroll();
    }
  });

  it("focuses a Thread directory L1 card, restores row focus on close, and leaves focus to the composer from the stub", async () => {
    const restoreScroll = mockScrollIntoView();
    try {
      const group = testGroup();
      const root: Message = {
        ...message("Kickoff notes", "user", "2026-01-01T09:00:00.000Z", "m1"),
        chat: "g1",
      };
      const thread = threadSummary("t1", "Kickoff notes", root);
      const approval: Approval = {
        ...firstUse,
        approval: "a-thread",
        chat: "g1",
        thread: "t1",
        acting: "u1",
      };
      const onDecide = vi.fn();
      requestGroupView("g1", "threads");
      const screen = view({
        conversationId: "g1",
        group,
        messages: [root],
        commands: groupBoardCommands([thread], [], [root]),
        groupApprovals: [approval],
        attentionEntries: [waitingApprovalEntry(approval)],
        onDecide,
      });
      const row = await waitFor(() => {
        const found = screen.container.querySelector<HTMLButtonElement>('[data-thread-id="t1"]');
        if (!found) throw new Error("no thread row");
        return found;
      });
      flush(() => fireEvent.click(row));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-wait-card")).toBe("a-thread"),
      );
      expect(document.activeElement?.closest("#thread-pane")).toBeTruthy();

      flush(() => fireEvent.click(screen.getByRole("button", { name: "Close Thread" })));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeNull());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-thread-id")).toBe("t1"),
      );

      flush(() => fireEvent.click(row));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
      const stub = screen.container.querySelector<HTMLButtonElement>("#group-composer-stub button");
      if (!stub) throw new Error("no composer stub");
      flush(() => fireEvent.click(stub));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeNull());
      await waitFor(() =>
        expect(document.activeElement?.closest("[class~='composer']")).toBeTruthy(),
      );
      expect(document.activeElement?.getAttribute("data-thread-id")).toBeNull();
      expect(onDecide).not.toHaveBeenCalled();
    } finally {
      restoreScroll();
    }
  });

  it("reloads Group threads on active_runs transitions and skips unrelated group object updates", async () => {
    const [groupSignal, setGroupSignal] = createSignal<Group>({
      ...testGroup(),
      status: "working",
      active_runs: [{ run: "r1", bot: "b1", thread_id: "t1", status: "running" }],
    });
    const commands = threadCommands();
    view({
      conversationId: "g1",
      group: groupSignal,
      status: "working",
      messages: [],
      commands,
    });
    const calls = commands.command as unknown as ReturnType<typeof vi.fn>;
    // Count directory pages only: the open Runs also name their Threads for
    // id reads, which are separate from the directory reload.
    const threadListCount = () =>
      calls.mock.calls.filter(
        ([name, args]) =>
          name === "group_threads_list" &&
          (args as { threads?: unknown } | undefined)?.threads === undefined,
      ).length;

    await waitFor(() => expect(threadListCount()).toBe(1));

    // A fresh group object with identical active_runs and background must not re-fetch.
    flush(() =>
      setGroupSignal({
        ...groupSignal(),
        description: "Updated description",
        active_runs: [{ run: "r1", bot: "b1", thread_id: "t1", status: "running" }],
      }),
    );
    await Promise.resolve();
    expect(threadListCount()).toBe(1);

    // A thread Run transition while group status stays working triggers a reload.
    flush(() =>
      setGroupSignal({
        ...groupSignal(),
        active_runs: [{ run: "r2", bot: "b1", thread_id: "t2", status: "running" }],
      }),
    );
    await waitFor(() => expect(threadListCount()).toBe(2));
  });

  it.each(["threads", "board"])(
    "clears picking and hides the guide in the %s view",
    async (target) => {
      stubMatchMedia({ width: 390 });
      const group = testGroup();
      const root = {
        ...message("Kickoff notes", "user", "2026-01-01T09:00:00.000Z", "m1"),
        chat: group.id,
      };
      const screen = view({
        conversationId: group.id,
        group,
        messages: [root],
        commands: groupBoardCommands(
          [threadSummary("m1", root.text, root)],
          [boardTask("m1")],
          [root],
        ),
      });
      const tab = await waitFor(() =>
        element<HTMLButtonElement>(screen.container, `[data-group-views] [data-value="${target}"]`),
      );
      const header = element<HTMLElement>(screen.container, "header");
      const more = within(header).getByRole("button", {
        name: t("group.more", { name: group.name }),
      });
      flush(() => fireEvent.click(more));
      const guide = await waitFor(() =>
        element<HTMLElement>(document.body, '[data-phone-action="pick-message"]'),
      );
      flush(() => fireEvent.click(guide));
      await waitFor(() => expect(header.classList.contains("chat__head--picking")).toBe(true));
      flush(() => fireEvent.click(tab));
      await waitFor(() => expect(header.classList.contains("chat__head--picking")).toBe(false));
      expect(shortcutLayerCount()).toBe(0);
      expect(screen.container.querySelector("[data-chat-stream]")).toBeNull();
      flush(() => fireEvent.click(more));
      await waitFor(() =>
        expect(document.querySelector('[data-group-action="mute"]')).toBeTruthy(),
      );
      expect(document.querySelector('[data-phone-action="pick-message"]')).toBeNull();
    },
  );

  it("portals the mobile filter into the view band and keeps arrow keys on the view tabs", async () => {
    stubMatchMedia({ width: 390 });
    const group = testGroup();
    const root: Message = {
      ...message("Kickoff notes", "user", "2026-01-01T09:00:00.000Z", "m1"),
      chat: "g1",
    };
    const thread = threadSummary("t1", "Kickoff notes", root);
    requestGroupView("g1", "threads");
    const screen = view({
      conversationId: "g1",
      group,
      messages: [root],
      commands: groupBoardCommands([thread], [], [root]),
    });
    const band = await waitFor(() => {
      const found = screen.container.querySelector<HTMLElement>("[data-group-views]");
      if (!found) throw new Error("no view band");
      return found;
    });
    const filter = await waitFor(() => {
      const found = band.querySelector<HTMLButtonElement>('button[aria-label="Filter"]');
      if (!found) throw new Error("no filter in view band");
      return found;
    });
    expect(band.querySelector("[data-group-views-actions]")?.contains(filter)).toBe(true);
    expect(screen.getAllByRole("button", { name: "Filter" })).toHaveLength(1);
    const segmented = band.querySelector<HTMLFieldSetElement>('[aria-label="Group view"]')!;
    expect(segmented.contains(filter)).toBe(false);
    expect(
      [...segmented.querySelectorAll<HTMLButtonElement>("button")].map((b) => b.dataset.value),
    ).toEqual(["stream", "threads"]);

    flush(() => fireEvent.click(filter));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    expect(filter.getAttribute("aria-expanded")).toBe("true");
    flush(() =>
      fireEvent.click(
        document.querySelector<HTMLButtonElement>('[role="dialog"] button[aria-label="Close"]')!,
      ),
    );
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(filter));

    const threadsTab = segmented.querySelector<HTMLButtonElement>('[data-value="threads"]')!;
    threadsTab.focus();
    flush(() => fireEvent.keyDown(threadsTab, { key: "ArrowRight" }));
    await waitFor(() => expect(screen.container.querySelector("#group-stream-panel")).toBeTruthy());
    expect(screen.container.querySelector("[data-group-views-actions]")).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Filter" })).toBeNull();
  });

  it("keeps exactly one filter button across desktop and phone viewport switches", async () => {
    const media = stubMatchMedia({ width: 390 });
    const group = testGroup();
    const root: Message = {
      ...message("Kickoff notes", "user", "2026-01-01T09:00:00.000Z", "m1"),
      chat: "g1",
    };
    const thread = threadSummary("t1", "Kickoff notes", root);
    requestGroupView("g1", "threads");
    const screen = view({
      conversationId: "g1",
      group,
      messages: [root],
      commands: groupBoardCommands([thread], [], [root]),
    });
    await waitFor(() =>
      expect(
        screen.container
          .querySelector("[data-group-views-actions]")
          ?.contains(screen.getByRole("button", { name: "Filter" })),
      ).toBe(true),
    );
    expect(screen.getAllByRole("button", { name: "Filter" })).toHaveLength(1);

    media.setWidth(1024);
    await waitFor(() => expect(screen.container.querySelector("[data-group-views]")).toBeNull());
    await waitFor(() =>
      expect(
        screen.container
          .querySelector("[data-head-filter]")
          ?.contains(screen.getByRole("button", { name: "Filter" })),
      ).toBe(true),
    );
    expect(screen.container.querySelector("[data-reading-bar]")).toBeNull();
    expect(screen.getAllByRole("button", { name: "Filter" })).toHaveLength(1);

    media.setWidth(390);
    await waitFor(() => expect(screen.container.querySelector("[data-group-views]")).toBeTruthy());
    await waitFor(() =>
      expect(
        screen.container
          .querySelector("[data-group-views-actions]")
          ?.contains(screen.getByRole("button", { name: "Filter" })),
      ).toBe(true),
    );
    expect(screen.getAllByRole("button", { name: "Filter" })).toHaveLength(1);
    expect(screen.container.querySelector("[data-reading-bar]")).toBeNull();
  });

  it("opens a mobile request row's waiting card and restores the row on return", async () => {
    const restoreScroll = mockScrollIntoView();
    try {
      stubMatchMedia({ width: 390 });
      const group = testGroup();
      const root: Message = {
        ...message("Kickoff notes", "user", "2026-01-01T09:00:00.000Z", "m1"),
        chat: "g1",
      };
      const thread = threadSummary("t1", "Kickoff notes", root);
      const approval: Approval = {
        ...firstUse,
        approval: "a-mobile-thread",
        chat: "g1",
        thread: "t1",
        acting: "u1",
      };
      const onDecide = vi.fn();
      requestGroupView("g1", "threads");
      const screen = view({
        conversationId: "g1",
        group,
        messages: [root],
        commands: groupBoardCommands([thread], [], [root]),
        groupApprovals: [approval],
        attentionEntries: [waitingApprovalEntry(approval)],
        onDecide,
      });
      const row = await waitFor(() => {
        const found = screen.container.querySelector<HTMLButtonElement>('[data-thread-id="t1"]');
        if (!found) throw new Error("no thread row");
        return found;
      });
      expect(row.textContent).toContain("Approval needed");
      expect(row.textContent).not.toContain("printf hi");
      expect(row.getAttribute("aria-label")).not.toContain("printf hi");
      flush(() => fireEvent.click(row));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-wait-card")).toBe("a-mobile-thread"),
      );
      expect(onDecide).not.toHaveBeenCalled();
      flush(() => fireEvent.click(screen.getByRole("button", { name: "Close Thread" })));
      await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeNull());
      await waitFor(() =>
        expect(document.activeElement?.getAttribute("data-thread-id")).toBe("t1"),
      );
    } finally {
      restoreScroll();
    }
  });

  function mobileSignalView() {
    stubMatchMedia({ width: 390 });
    const group = testGroup();
    const root: Message = {
      ...message("Kickoff notes", "user", "2026-01-01T09:00:00.000Z", "m1"),
      chat: "g1",
    };
    const threads: ThreadSummary[] = [
      { ...threadSummary("fail", "Failed run", root), status: "failed" },
      threadSummary("blocked", "Review access", root),
      threadSummary("draft-only", "Quiet note", root),
      { ...threadSummary("work-draft", "Editing note", root), status: "working" },
      { ...threadSummary("work", "Running note", root), status: "working" },
    ];
    const blockedTask: TaskView = { ...boardTask("blocked"), state: "blocked" };
    requestGroupView("g1", "threads");
    const screen = view({
      conversationId: "g1",
      group,
      messages: [root],
      commands: groupBoardCommands(threads, [blockedTask], [root]),
      threadDrafts: {
        blocked: "Blocked draft",
        "draft-only": "Draft text",
        "work-draft": "Working draft",
      },
    });
    const row = (id: string) =>
      screen.container.querySelector<HTMLButtonElement>(`[data-thread-id="${id}"]`);
    return { screen, row };
  }

  async function chooseMobileFilter(screen: ReturnType<typeof view>, label: string): Promise<void> {
    const filter = screen.container.querySelector<HTMLButtonElement>(
      '[data-group-views] button[aria-label="Filter"]',
    );
    if (!filter) throw new Error("no view-band filter");
    flush(() => fireEvent.click(filter));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    const option = [...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')].find(
      (button) => button.textContent?.includes(label),
    );
    if (!option) throw new Error(`no filter option ${label}`);
    flush(() => fireEvent.click(option));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
  }

  it("shows exception before draft before working in mobile rows", async () => {
    const { row } = mobileSignalView();
    await waitFor(() => expect(row("fail")).toBeTruthy());
    const failed = row("fail")!;
    expect(failed.textContent).toContain("Run failed");
    expect(failed.textContent).not.toContain("Draft");
    expect(failed.querySelector('[data-thread-signal="exception"]')?.textContent).toContain(
      "Run failed",
    );
    const blocked = row("blocked")!;
    expect(blocked.textContent).toContain("Blocked");
    expect(blocked.textContent).not.toContain("Draft");
    const draftOnly = row("draft-only")!;
    expect(draftOnly.textContent).toContain("Draft");
    expect(draftOnly.querySelector('[data-thread-signal="draft"] use')?.getAttribute("href")).toBe(
      "/sprite.svg#i-edit",
    );
    const workDraft = row("work-draft")!;
    expect(workDraft.textContent).toContain("Draft");
    expect(workDraft.textContent).not.toContain("Working");
    expect(workDraft.querySelector('[data-thread-signal="working"]')).toBeNull();
    const work = row("work")!;
    expect(work.textContent).toContain("Working");
    expect(work.querySelector('[data-thread-signal="working"] circle')).toBeNull();
  });

  it("suppresses the signal already expressed by the mobile filter condition", async () => {
    const { screen, row } = mobileSignalView();
    await waitFor(() => expect(row("draft-only")).toBeTruthy());

    await chooseMobileFilter(screen, "Drafts");
    expect(row("fail")).toBeNull();
    const blocked = row("blocked")!;
    expect(blocked.textContent).toContain("Blocked");
    expect(blocked.querySelector('[data-thread-signal="draft"]')).toBeNull();
    const draftOnly = row("draft-only")!;
    expect(draftOnly.querySelector("[data-thread-signal]")).toBeNull();
    const workDraft = row("work-draft")!;
    expect(workDraft.textContent).toContain("Working");
    expect(workDraft.querySelector('[data-thread-signal="draft"]')).toBeNull();

    await chooseMobileFilter(screen, "Working");
    expect(row("draft-only")).toBeNull();
    const work = row("work")!;
    expect(work.querySelector("[data-thread-signal]")).toBeNull();
    const workingDraft = row("work-draft")!;
    expect(workingDraft.textContent).toContain("Draft");
    expect(workingDraft.querySelector('[data-thread-signal="working"]')).toBeNull();
  });

  it("loads archived Thread and Task lists for a deep-linked archived Thread", async () => {
    const group = testGroup();
    const archivedSummary: ThreadSummary = {
      thread: {
        id: "t1",
        chat: "g1",
        author: { kind: "user", id: "u1" },
        preview: "Archived work",
        created: "2026-01-01T09:00:00.000Z",
        created_seq: "1",
        reply_count: 0,
        participants: [{ kind: "user", id: "u1" }],
        last_activity: "2026-01-01T09:00:00.000Z",
        last_activity_seq: "1",
        archived_at: "2026-01-02T00:00:00.000Z",
      },
      status: "idle",
    };
    const archivedTask: TaskView = {
      task: "tk-t1",
      group: "g1",
      root_message: "t1",
      thread: "t1",
      owner: "u1",
      assignee: null,
      tags: [],
      needs: [],
      state: "completed",
      active_run: null,
      claimed_by: null,
      created: "2026-01-01T09:00:00.000Z",
      changed_seq: "1",
      archived_at: "2026-01-02T00:00:00.000Z",
    };
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "group_threads_list") {
        return args?.archived === "only" ? [archivedSummary] : [];
      }
      if (name === "task_list") return args?.archived === "only" ? [archivedTask] : [];
      if (name === "conversation_read") return { messages: [], has_more: false };
      if (name === "background_process_list") return { sessions: [] };
      if (name === "quota_status") return null;
      if (name === "group_show") return group;
      return {};
    });
    const [threadRequest, setThreadRequest] = createSignal<{
      group: string;
      thread: string;
      request: number;
    } | null>({ group: "g1", thread: "t1", request: 1 });
    const screen = view({
      conversationId: "g1",
      group,
      messages: [],
      commands: { command } as unknown as Commands,
      threadRequest,
      onClearThreadRequest: () => setThreadRequest(null),
    });
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("group_threads_list", {
        group: "g1",
        archived: "only",
        limit: 30,
      }),
    );
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("task_list", {
        group: "g1",
        archived: "only",
      }),
    );
    await waitFor(() =>
      expect(screen.container.textContent).toContain(
        "Archived · Sending a new message restores it to the list",
      ),
    );
  });

  it("reads a deep-linked archived Thread by id when it is past the archived first page", async () => {
    const group = testGroup();
    const archivedPage = Array.from({ length: 30 }, (_, index) => {
      const summary = directoryThread(`a${index + 1}`, `${index + 1}`, `Archived ${index + 1}`);
      return {
        ...summary,
        thread: { ...summary.thread, archived_at: "2026-01-02T00:00:00.000Z" },
      };
    });
    const targetSummary = directoryThread("t-old", "1", "Old archived work");
    const target = {
      ...targetSummary,
      thread: { ...targetSummary.thread, archived_at: "2026-01-02T00:00:00.000Z" },
    };
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "group_threads_list") {
        if (Array.isArray(args?.threads)) {
          return args.archived === "only" && (args.threads as string[]).includes("t-old")
            ? [target]
            : [];
        }
        if (args?.archived === "only") return archivedPage;
        return [];
      }
      if (name === "task_list") return [];
      if (name === "conversation_read") return { messages: [], has_more: false };
      if (name === "background_process_list") return { sessions: [] };
      if (name === "quota_status") return null;
      if (name === "group_show") return group;
      return {};
    });
    const [threadRequest, setThreadRequest] = createSignal<{
      group: string;
      thread: string;
      request: number;
    } | null>({ group: "g1", thread: "t-old", request: 1 });
    const screen = view({
      conversationId: "g1",
      group,
      messages: [],
      commands: { command } as unknown as Commands,
      threadRequest,
      onClearThreadRequest: () => setThreadRequest(null),
    });
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("group_threads_list", {
        group: "g1",
        archived: "only",
        threads: ["t-old"],
      }),
    );
    await waitFor(() =>
      expect(screen.container.textContent).toContain(
        "Archived · Sending a new message restores it to the list",
      ),
    );
  });

  it("hides the Group Board create action from a read-only member", async () => {
    const readGroup: Group = {
      ...testGroup(),
      owner: "u2",
      members: [{ member: { kind: "user", id: "u1" }, role: "read" }],
    };
    requestGroupView("g1", "board");
    const screen = view({
      conversationId: "g1",
      group: readGroup,
      messages: [],
      commands: groupBoardCommands([], [], []),
    });
    await waitFor(() => expect(screen.container.querySelector("#group-board-panel")).toBeTruthy());
    await waitFor(() => expect(screen.getByText(t("group.reading.noTasks"))).toBeTruthy());
    expect(screen.queryByRole("button", { name: "New Task" })).toBeNull();
    cleanup();

    const postGroup: Group = {
      ...testGroup(),
      owner: "u2",
      members: [{ member: { kind: "user", id: "u1" }, role: "post" }],
    };
    requestGroupView("g1", "board");
    const writable = view({
      conversationId: "g1",
      group: postGroup,
      messages: [],
      commands: groupBoardCommands([], [], []),
    });
    await waitFor(() => expect(writable.getByRole("button", { name: "New Task" })).toBeTruthy());
  });

  it("keeps a blank Group Board to one create action, one text archive entry, and no filter", async () => {
    for (const width of [390, 1024]) {
      const media = stubMatchMedia({ width });
      requestGroupView("g1", "board");
      const screen = view({
        conversationId: "g1",
        group: testGroup(),
        messages: [],
        commands: groupBoardCommands([], [], []),
      });
      await waitFor(() => expect(screen.getByText(t("group.reading.noTasks"))).toBeTruthy());
      expect(screen.queryByRole("button", { name: "Filter" })).toBeNull();
      expect(screen.queryByRole("button", { name: "Create Task" })).toBeNull();
      expect(screen.getAllByRole("button", { name: "New Task" })).toHaveLength(1);
      expect(screen.getAllByRole("button", { name: "View archived" })).toHaveLength(1);
      expect(screen.queryByRole("button", { name: /Jump to group/ })).toBeNull();
      expect(screen.container.querySelector("[data-group-bar]")).toBeNull();
      expect(screen.container.querySelector("[data-current]")).toBeNull();
      cleanup();
      media.restore();
    }
  });

  it("hides the active-task filter while Archived is open and restores its applied draft on return", async () => {
    for (const width of [390, 1024]) {
      const media = stubMatchMedia({ width });
      const group = testGroup();
      const root: Message = {
        ...message("Ship the launch", "user", "2026-01-01T09:00:00.000Z", "m1"),
        chat: "g1",
      };
      const active: TaskView = { ...boardTask("m1"), tags: ["design"] };
      const archived: TaskView = {
        ...boardTask("m-archived", "completed"),
        task: "tk-archived",
        tags: ["design"],
        archived_at: "2026-01-02T00:00:00.000Z",
      };
      const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
        if (name === "task_list") return args?.archived === "only" ? [archived] : [active];
        if (name === "group_threads_list") return [];
        if (name === "conversation_read") return { messages: [root], has_more: false };
        if (name === "background_process_list") return { sessions: [] };
        if (name === "quota_status") return null;
        if (name === "group_show") return group;
        return {};
      });
      requestGroupView("g1", "board");
      const screen = view({
        conversationId: "g1",
        group,
        messages: [root],
        commands: { command } as unknown as Commands,
      });
      const filterButton = await waitFor(() => screen.getByRole("button", { name: "Filter" }));
      flush(() => fireEvent.click(filterButton));
      const sheet = await waitFor(() => {
        const found = document.querySelector<HTMLElement>('[role="dialog"]');
        if (!found) throw new Error("no board filter sheet");
        return found;
      });
      const design = [...sheet.querySelectorAll<HTMLButtonElement>("button")].find(
        (button) => button.textContent?.trim() === "design",
      );
      if (!design) throw new Error("no design tag chip");
      flush(() => fireEvent.click(design));
      const close = [...sheet.querySelectorAll<HTMLButtonElement>("button")].find(
        (button) => button.getAttribute("aria-label") === "Close",
      );
      if (!close) throw new Error("no close filter button");
      flush(() => fireEvent.click(close));
      await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
      expect(filterButton.getAttribute("aria-label")).toBe("Filter");
      expect(screen.container.querySelector("[data-board-filter-info]")).toBeNull();
      flush(() => fireEvent.click(filterButton));
      const reopened = await waitFor(() => {
        const found = document.querySelector<HTMLElement>('[role="dialog"]');
        if (!found) throw new Error("no reopened board filter sheet");
        return found;
      });
      const reopenedDesign = [...reopened.querySelectorAll<HTMLButtonElement>("button")].find(
        (button) => button.textContent?.trim() === "design",
      );
      expect(reopenedDesign?.getAttribute("aria-pressed")).toBe("false");
      flush(() => fireEvent.click(reopenedDesign!));
      const apply = [...reopened.querySelectorAll<HTMLButtonElement>("button")].find(
        (button) => button.textContent?.trim() === "Apply filters",
      );
      if (!apply) throw new Error("no apply filters button");
      flush(() => fireEvent.click(apply));
      await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
      await waitFor(() => expect(screen.getByRole("button", { name: "Filtered" })).toBeTruthy());
      const jump = await waitFor(() => {
        const found = screen.queryByRole<HTMLButtonElement>("button", {
          name: /Jump to group/,
        });
        if (!found) throw new Error("no jump control");
        return found;
      });
      flush(() => fireEvent.click(jump));
      const menu = await waitFor(() => {
        const found = document.querySelector<HTMLElement>('[role="menu"]');
        if (!found) throw new Error("no jump menu");
        return found;
      });
      flush(() => fireEvent.click(within(menu).getByRole("menuitem", { name: "View archived" })));
      await waitFor(() => expect(screen.getByRole("heading", { name: "Archived" })).toBeTruthy());
      expect(screen.queryByRole("button", { name: /^Filter/ })).toBeNull();
      const back = screen.getByRole("button", { name: "Back to Tasks" });
      await waitFor(() => expect(document.activeElement).toBe(back));
      flush(() => fireEvent.click(back));
      await waitFor(() => expect(screen.queryByRole("heading", { name: "Archived" })).toBeNull());
      const restored = await waitFor(() => screen.getByRole("button", { name: "Filtered" }));
      expect(restored.getAttribute("data-filter-active")).toBe("true");
      expect(screen.container.querySelector("[data-board-filter-info]")?.textContent).toContain(
        "design",
      );
      cleanup();
      media.restore();
    }
  });

  it("names an archived Task without an explicit title from its archived Thread preview", async () => {
    const group = testGroup();
    const archivedTask: TaskView = {
      ...boardTask("m-archived", "completed"),
      task: "tk-archived",
      title: undefined,
      archived_at: "2026-01-02T00:00:00.000Z",
    };
    const archivedThread: ThreadSummary = {
      thread: {
        id: "m-archived",
        chat: "g1",
        author: { kind: "user", id: "u1" },
        preview: "Archived preview",
        created: "2026-01-01T09:00:00.000Z",
        created_seq: "1",
        reply_count: 0,
        participants: [{ kind: "user", id: "u1" }],
        last_activity: "2026-01-01T09:00:00.000Z",
        last_activity_seq: "1",
        archived_at: "2026-01-02T00:00:00.000Z",
      },
      status: "idle",
    };
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "task_list") return args?.archived === "only" ? [archivedTask] : [];
      if (name === "group_threads_list") {
        return args?.archived === "only" ? [archivedThread] : [];
      }
      if (name === "conversation_read") return { messages: [], has_more: false };
      if (name === "background_process_list") return { sessions: [] };
      if (name === "quota_status") return null;
      if (name === "group_show") return group;
      return {};
    });
    requestGroupView("g1", "board");
    const screen = view({
      conversationId: "g1",
      group,
      messages: [],
      commands: { command } as unknown as Commands,
    });
    await waitFor(() => expect(screen.container.querySelector("#group-board-panel")).toBeTruthy());
    const entry = await waitFor(() => {
      const found = screen.getAllByRole<HTMLButtonElement>("button", { name: "View archived" })[0];
      if (!found) throw new Error("no archived entry");
      return found;
    });
    flush(() => fireEvent.click(entry));
    await waitFor(() =>
      expect(
        screen.container.querySelector('[data-archived-task="tk-archived"]')?.textContent,
      ).toContain("Archived preview"),
    );
    expect(command).toHaveBeenCalledWith("group_threads_list", {
      group: "g1",
      archived: "only",
      limit: 30,
    });
  });

  function directoryThread(id: string, seq: string, preview = `Thread ${id}`): ThreadSummary {
    return {
      thread: {
        id,
        chat: "g1",
        author: { kind: "user", id: "u1" },
        preview,
        created: "2026-01-01T09:00:00.000Z",
        created_seq: seq,
        reply_count: 0,
        participants: [{ kind: "user", id: "u1" }],
        last_activity: "2026-01-01T09:00:00.000Z",
        last_activity_seq: seq,
      },
      status: "idle",
    };
  }

  it("pages the Thread directory, reads referenced Threads by id, and loads the older page on demand", async () => {
    const group = testGroup();
    const firstPage = Array.from({ length: 30 }, (_, index) =>
      directoryThread(`t${index + 1}`, `${index + 1}`),
    );
    const older = directoryThread("t31", "31", "Older thread");
    const task = boardTask("m-task");
    const referenced = (id: string) => directoryThread(id, id, `Referenced ${id}`);
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "task_list") return args?.archived === "only" ? [] : [task];
      if (name === "group_threads_list") {
        if (args?.archived === "only") return [];
        if (Array.isArray(args?.threads)) {
          return (args.threads as string[]).map(referenced);
        }
        if (args?.before_seq !== undefined) return [older];
        return firstPage;
      }
      if (name === "conversation_read") return { messages: [], has_more: false };
      if (name === "background_process_list") return { sessions: [] };
      if (name === "quota_status") return null;
      if (name === "group_show") return group;
      return {};
    });
    requestGroupView("g1", "threads");
    const screen = view({
      conversationId: "g1",
      group,
      messages: [],
      commands: { command } as unknown as Commands,
      unreadThreads: {
        "m-unread": {
          thread: "m-unread",
          root_preview: "Unread root",
          reply_count: 1,
          read_seq: "1",
          latest_seq: "2",
          latest_at: "2026-01-01T09:05:00.000Z",
          latest_author: { kind: "bot", id: "b1" },
          latest_preview: "Unread reply",
          latest_file: false,
          latest_card: false,
          has_mention: false,
        },
      },
      threadDrafts: { "m-draft": "Draft reply" },
    });
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("group_threads_list", { group: "g1", limit: 30 }),
    );
    await waitFor(() => {
      const requested = new Set(
        command.mock.calls
          .filter(
            ([name, args]) =>
              name === "group_threads_list" &&
              Array.isArray((args as { threads?: unknown } | undefined)?.threads),
          )
          .flatMap(([, args]) => (args as { threads: string[] }).threads),
      );
      expect([...requested].sort()).toEqual(["m-draft", "m-task", "m-unread"]);
    });
    await waitFor(() =>
      expect(screen.container.querySelector('[data-thread-id="m-unread"]')).toBeTruthy(),
    );
    const more = await waitFor(() =>
      screen.getByRole<HTMLButtonElement>("button", { name: "Load earlier threads" }),
    );
    flush(() => fireEvent.click(more));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("group_threads_list", {
        group: "g1",
        limit: 30,
        before_seq: "30",
        before_thread: "t30",
      }),
    );
    await waitFor(() =>
      expect(screen.container.querySelector('[data-thread-id="t31"]')).toBeTruthy(),
    );
    expect(screen.queryByRole("button", { name: "Load earlier threads" })).toBeNull();
  });

  it("reads the whole Group's participated Threads when the mine filter is chosen", async () => {
    const group = testGroup();
    const referenced = (id: string) => directoryThread(id, id, `Participated ${id}`);
    const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
      if (name === "task_list") return [];
      if (name === "group_threads_list") {
        if (Array.isArray(args?.threads)) {
          return (args.threads as string[]).map(referenced);
        }
        return [];
      }
      if (name === "conversation_read") return { messages: [], has_more: false };
      if (name === "background_process_list") return { sessions: [] };
      if (name === "quota_status") return null;
      if (name === "group_show") return group;
      return {};
    });
    requestGroupView("g1", "threads");
    const screen = view({
      conversationId: "g1",
      group,
      messages: [],
      commands: { command } as unknown as Commands,
      participatedThreadIds: ["p1", "p2"],
    });
    const filter = await waitFor(() =>
      screen.getByRole<HTMLButtonElement>("button", { name: "Filter" }),
    );
    flush(() => fireEvent.click(filter));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    const mine = [...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')].find(
      (button) => button.textContent?.includes(t("group.directory.mine")),
    );
    if (!mine) throw new Error("no Mine filter option");
    flush(() => fireEvent.click(mine));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("group_threads_list", {
        group: "g1",
        threads: ["p1", "p2"],
      }),
    );
    await waitFor(() =>
      expect(screen.container.querySelector('[data-thread-id="p1"]')).toBeTruthy(),
    );
    expect(screen.container.querySelector('[data-thread-id="p2"]')).toBeTruthy();

    // Choosing All again leaves the mine-only Threads behind: they complete
    // that filter without becoming extra directory pages.
    const again = await waitFor(() =>
      screen.getByRole<HTMLButtonElement>("button", { name: "Filter" }),
    );
    flush(() => fireEvent.click(again));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    const all = [...document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button')].find(
      (button) => button.textContent?.includes(t("group.directory.all")),
    );
    if (!all) throw new Error("no All filter option");
    flush(() => fireEvent.click(all));
    await waitFor(() => expect(screen.container.querySelector('[data-thread-id="p1"]')).toBeNull());
    expect(screen.container.querySelector('[data-thread-id="p2"]')).toBeNull();
  });
});

describe("ChatView Group message interaction cleanup", () => {
  function rootMessage(): Message {
    return {
      ...message(
        "First paragraph to copy.\n\nSecond paragraph stays.",
        "bot",
        "2026-01-02T09:00:00.000Z",
        "m1",
      ),
      chat: "g1",
    };
  }

  function touchPointer(type: string, clientY: number): MouseEvent {
    const event = new MouseEvent(type, {
      bubbles: true,
      cancelable: true,
      button: 0,
      clientX: 20,
      clientY,
    });
    Object.defineProperties(event, {
      pointerType: { value: "touch" },
      pointerId: { value: 1 },
      isPrimary: { value: true },
    });
    return event;
  }

  async function openSelection(screen: ReturnType<typeof view>) {
    const article = await waitFor(() =>
      element<HTMLElement>(screen.container, 'article[data-message="m1"]'),
    );
    const trigger = within(article).getByRole("button", { name: /message actions:/i });
    flush(() => fireEvent.click(trigger));
    const select = await waitFor(() =>
      element<HTMLButtonElement>(document.body, '[data-message-menu-action="selectText"]'),
    );
    flush(() => fireEvent.click(select));
    await waitFor(() =>
      expect(screen.container.querySelector("[data-selection-bar]")).toBeTruthy(),
    );
    return article;
  }

  it("keeps the Group live region mounted when native copy ends selection", async () => {
    stubMatchMedia({ width: 390 });
    const group = testGroup();
    const screen = view({
      conversationId: group.id,
      group,
      messages: [rootMessage()],
      commands: threadCommands(),
    });
    const initial = [...screen.container.querySelectorAll('[aria-live="polite"]')];
    const article = await openSelection(screen);
    const live = screen.getByText(t("chat.selection.entered"));
    expect(initial).toContain(live);
    expect(live.getAttribute("role")).toBe("status");
    flush(() => document.dispatchEvent(new Event("copy", { bubbles: true })));
    await waitFor(() => expect(live.textContent).toBe(t("chat.selection.copied")));
    expect(live.isConnected).toBe(true);
    expect(screen.container.querySelector("[data-selection-bar]")).toBeNull();
    expect(article.hasAttribute("data-selecting-text")).toBe(false);
  });

  it("clears Group text selection when a Thread opens without moving focus", async () => {
    stubMatchMedia({ width: 390 });
    const group = testGroup();
    const [threadRequest, setThreadRequest] = createSignal<{
      group: string;
      thread: string;
      request: number;
    } | null>(null);
    const screen = view({
      conversationId: group.id,
      group,
      messages: [rootMessage()],
      commands: threadCommands(),
      threadRequest,
      onClearThreadRequest: () => setThreadRequest(null),
    });
    const article = await openSelection(screen);
    expect(article.getAttribute("data-selecting-text")).toBe("true");
    const back = screen.getByRole<HTMLButtonElement>("button", { name: t("chat.back") });
    back.focus();
    expect(document.activeElement).toBe(back);

    flush(() => setThreadRequest({ group: group.id, thread: "m1", request: 1 }));
    await waitFor(() => expect(screen.container.querySelector("#thread-pane")).toBeTruthy());
    await waitFor(() => expect(screen.container.querySelector("[data-selection-bar]")).toBeNull());
    expect(article.hasAttribute("data-selecting-text")).toBe(false);
    expect(document.activeElement).toBe(back);
    expect(window.getSelection()?.toString() ?? "").toBe("");
  });

  it("clears the Group hold hint when Canvas opens", async () => {
    stubMatchMedia({ width: 1200 });
    const group = testGroup();
    const screen = view({
      conversationId: group.id,
      group,
      messages: [rootMessage()],
      commands: canvasCommands(
        () => ({}),
        () => group,
      ),
    });
    await waitFor(() =>
      expect(screen.container.querySelector('article[data-message="m1"]')).toBeTruthy(),
    );
    const stream = element<HTMLElement>(screen.container, "[data-chat-stream]");
    Object.defineProperty(stream, "scrollTop", { configurable: true, writable: true, value: 0 });
    const input = element<HTMLTextAreaElement>(screen.container, "textarea");
    const baseline = input.placeholder;
    flush(() => stream.dispatchEvent(touchPointer("pointerdown", 20)));
    flush(() => stream.dispatchEvent(touchPointer("pointermove", 40)));
    stream.scrollTop = 80;
    flush(() => stream.dispatchEvent(new Event("scroll")));
    await waitFor(() => expect(input.placeholder).toBe(t("chat.message.holdHint")));

    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(screen.container, "#group-view-canvas")),
    );
    await waitFor(() => expect(input.placeholder).toBe(baseline));
    expect(input.placeholder).not.toBe(t("chat.message.holdHint"));
  });
});
