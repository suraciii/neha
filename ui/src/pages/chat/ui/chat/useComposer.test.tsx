import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Group, MessageRoute, SendOutcome, User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { useComposerFit } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import type { ChatQuote } from "../../model/chatQuote";
import { chatPortsFromFlat } from "./chatPorts.testkit";
import { ChatViewProvider } from "./context";
import { createChatIdentity } from "./identity";
import {
  type ComposerContext,
  type ComposerContextKeep,
  type ComposerContextSlot,
  type ComposerController,
  createComposer,
  isImageFile,
  type PendingAttachment,
} from "./useComposer";

function namedBot(id: string, computer: string, name = id): Bot {
  return { id, name, computer } as unknown as Bot;
}

const account = {
  id: "u1",
  display_name: "Ada",
  is_admin: false,
  role: "member",
} as unknown as Account;

// A folder arrives as a File with no bytes and no MIME type: that is the shape
// a drop leaves when the entry API is unavailable, and the one jsdom gives.
const droppedFolder = (name = "Reports") => new File([], name, { type: "" });
const droppedFile = () => new File(["hello"], "notes.txt", { type: "text/plain" });

interface DropParts {
  event: DragEvent;
  preventDefault: ReturnType<typeof vi.fn>;
}

function dropEvent(files: File[]): DropParts {
  const preventDefault = vi.fn();
  const event = {
    preventDefault,
    dataTransfer: {
      files: files as unknown as FileList,
      items: [] as unknown as DataTransferItemList,
      types: ["Files"],
    },
  };
  return { event: event as unknown as DragEvent, preventDefault };
}

// A drop whose entry API answers for each item: the shape Electron's drag
// leaves for both a folder and an empty file.
function dropItemsEvent(
  items: { file: File; entry: { isDirectory: boolean } | null }[],
): DropParts {
  const preventDefault = vi.fn();
  const event = {
    preventDefault,
    dataTransfer: {
      files: items.map((item) => item.file) as unknown as FileList,
      items: items.map((item) => ({
        getAsFile: () => item.file,
        webkitGetAsEntry: () => item.entry,
      })) as unknown as DataTransferItemList,
      types: ["Files"],
    },
  };
  return { event: event as unknown as DragEvent, preventDefault };
}

// The desktop shell the case needs. `localComputerId` mirrors the shell's
// contract: with no candidate it answers this machine's own paired Computer
// id, so a machine that is not paired reads as nowhere.
function useShell(
  overrides: {
    resolve?: (file: File) => Promise<string | null>;
    localId?: (candidate?: string) => Promise<string | null>;
  } = {},
) {
  const shell = {
    openSpaces: () => {},
    localComputerId: vi.fn(overrides.localId ?? (async () => "p1")),
    resolveDroppedFolderPath: vi.fn(overrides.resolve ?? (async () => "/Users/ada/Reports")),
  };
  Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
  return shell;
}

interface Mount {
  controller: ComposerController;
  container: HTMLElement;
  state: { draft: string; quote: ChatQuote | null; quoteRevision: number; edits: number };
  setRetiring: (leaving: boolean) => void;
  setError: (error: string | null) => void;
}

function mountComposer(
  options: {
    bot?: Bot | null;
    group?: Group | null;
    bots?: Bot[];
    localComputerId?: string | null;
    draft?: string;
    error?: string | null;
    quote?: ChatQuote | null;
    quoteRevision?: number;
    onQuote?: (quote: ChatQuote | null) => void;
    onSend?: (
      text: string,
      files: File[],
      route?: MessageRoute,
      inFlightMode?: undefined,
      onSent?: undefined,
      options?: import("@/shared/api").SendOptions,
    ) => Promise<SendOutcome>;
    keep?: ComposerContextKeep;
    blocked?: () => boolean;
    editsAllowed?: () => boolean;
    sendBlockedOffline?: () => boolean;
  } = {},
): Mount & { unmount: () => void } {
  const state = {
    draft: options.draft ?? "",
    quote: options.quote ?? null,
    quoteRevision: options.quoteRevision ?? 0,
    edits: 0,
  };
  const [retiring, setRetiring] = createSignal(false);
  const [error, setError] = createSignal<string | null>(options.error ?? null);
  const viewProps: Parameters<typeof createComposer>[0] = {
    bot: options.bot ?? null,
    group: options.group ?? null,
    localComputerId: options.localComputerId,
    submitting: false,
    draft: state.draft,
    get error() {
      return error();
    },
    get edits() {
      return state.edits;
    },
    get quote() {
      return state.quote;
    },
    get quoteRevision() {
      return state.quoteRevision;
    },
    get retiring() {
      return retiring();
    },
    sendBlockedOffline: options.sendBlockedOffline,
    onDraft: (text) => {
      state.draft = text;
      viewProps.draft = text;
    },
    onEdit: (text) => {
      state.draft = text;
      state.edits += 1;
      viewProps.draft = text;
    },
    onQuote: (quote) => {
      state.quote = quote;
      state.quoteRevision += 1;
      options.onQuote?.(quote);
    },
    onSend: async (text, files, route, _inFlightMode, _onSent, sendOptions) =>
      options.onSend
        ? sendOptions === undefined
          ? options.onSend(text, files, route)
          : options.onSend(text, files, route, undefined, undefined, sendOptions)
        : ("sent" as SendOutcome),
  };
  let controller: ComposerController | undefined;
  const view = render(() => {
    const identity = createChatIdentity({
      account,
      bot: viewProps.bot,
      chat: null,
      group: viewProps.group,
      bots: options.bots ?? [],
      users: [] as User[],
    });
    controller = createComposer(
      viewProps,
      identity,
      () => {},
      viewProps.onSend,
      options.blocked ?? (() => false),
      options.keep,
      undefined,
      options.editsAllowed,
    );
    return <textarea ref={controller.setComposer} />;
  });
  if (!controller) throw new Error("the composer did not mount");
  return {
    controller,
    container: view.container,
    state,
    setRetiring,
    setError,
    unmount: view.unmount,
  };
}

function pickFiles(controller: ComposerController, files: File[]) {
  const input = { files, value: "" };
  controller.pick({ currentTarget: input } as unknown as Event);
  flush();
}

function pasteFiles(controller: ComposerController, files: File[]) {
  const preventDefault = vi.fn();
  controller.onPaste({
    preventDefault,
    clipboardData: { files },
  } as unknown as ClipboardEvent);
  flush();
  return preventDefault;
}

const twoBotGroup = {
  id: "g1",
  members: [{ member: { kind: "bot", id: "b1" } }, { member: { kind: "bot", id: "b2" } }],
} as unknown as Group;

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("the composer's dropped folders", () => {
  it("keeps local attachments editable while the send gate waits for the Model list", () => {
    const { controller } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      blocked: () => true,
      editsAllowed: () => true,
    });
    const { event, preventDefault } = dropEvent([droppedFile()]);
    controller.onDrop(event);
    expect(preventDefault).toHaveBeenCalled();
    flush();
    expect(controller.attachments().map((entry) => entry.file.name)).toEqual(["notes.txt"]);
    pasteFiles(controller, [droppedFile()]);
    expect(controller.attachments()).toHaveLength(2);
    // The send gate still refuses while the Model list is not ready.
    expect(controller.canSend()).toBe(false);

    const locked = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      blocked: () => true,
      editsAllowed: () => false,
    });
    pasteFiles(locked.controller, [droppedFile()]);
    locked.controller.onDrop(dropEvent([droppedFile()]).event);
    expect(locked.controller.attachments()).toHaveLength(0);
  });

  it("a browser turns a dropped folder into one calm hint, never an attachment", async () => {
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const { event, preventDefault } = dropEvent([droppedFolder()]);
    controller.onDrop(event);
    await waitFor(() => expect(controller.dropNotice()).toContain("desktop app"));
    expect(preventDefault).toHaveBeenCalled();
    expect(controller.attachments()[0]?.file ?? null).toBeNull();
    expect(state.draft).toBe("");
  });

  it("an older shell with no folder answer says the same thing", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: { openSpaces: () => {} },
    });
    const { controller } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(controller.dropNotice()).toContain("paste its path"));
    expect(controller.attachments()[0]?.file ?? null).toBeNull();
  });

  it("the desktop shell turns a dropped folder into a path at the caret", async () => {
    const shell = useShell();
    const { controller, container, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "see ",
    });
    const field = container.querySelector("textarea");
    if (!field) throw new Error("no draft field");
    field.value = "see ";
    field.selectionStart = 4;
    const dropped = droppedFolder();
    controller.onDrop(dropEvent([dropped]).event);
    await waitFor(() => expect(state.draft).toBe("see `/Users/ada/Reports` "));
    expect(shell.resolveDroppedFolderPath).toHaveBeenCalledWith(dropped);
    expect(controller.attachments()[0]?.file ?? null).toBeNull();
    expect(controller.dropNotice()).toBeNull();
  });

  it("a folder path lands at the caret, not only at the end", async () => {
    useShell();
    const { controller, container, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "see  next",
    });
    const field = container.querySelector("textarea");
    if (!field) throw new Error("no draft field");
    field.value = "see  next";
    field.selectionStart = 4;
    field.selectionEnd = 4;
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(state.draft).toBe("see `/Users/ada/Reports` next"));
  });

  it("a desktop shell says this Bot cannot reach the machine's folders", async () => {
    const shell = useShell({ localId: async () => null });
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p9", "Sage") });
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() =>
      expect(controller.dropNotice()).toBe("This Bot cannot access folders on this computer."),
    );
    expect(shell.localComputerId).toHaveBeenCalled();
    expect(state.draft).toBe("");
    expect(controller.attachments()[0]?.file ?? null).toBeNull();
  });

  it("says the same in Chinese", async () => {
    setLocale("zh-CN");
    useShell({ localId: async () => null });
    const { controller } = mountComposer({ bot: namedBot("b1", "p9", "Sage") });
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() =>
      expect(controller.dropNotice()).toBe("当前 Bot 无法访问这台电脑上的文件夹。"),
    );
  });

  it("a folder the shell cannot resolve stays a hint", async () => {
    useShell({ resolve: async () => null });
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(controller.dropNotice()).toContain("paste its path"));
    expect(state.draft).toBe("");
    expect(controller.attachments()[0]?.file ?? null).toBeNull();
  });

  it("a plain file still rides along as the attachment", async () => {
    useShell();
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const file = droppedFile();
    const { event, preventDefault } = dropEvent([file]);
    controller.onDrop(event);
    await waitFor(() => expect(controller.attachments()[0]?.file ?? null).toBe(file));
    expect(preventDefault).toHaveBeenCalled();
    expect(controller.dropNotice()).toBeNull();
    expect(state.draft).toBe("");
  });

  it("a Bot granted this machine takes the path even with a Home elsewhere", async () => {
    useShell();
    const granted = {
      id: "b1",
      name: "Sage",
      computer: "p9",
      granted_computers: ["p1"],
    } as unknown as Bot;
    const { controller, container, state } = mountComposer({ bot: granted, draft: "see " });
    const field = container.querySelector("textarea");
    if (!field) throw new Error("no draft field");
    field.value = "see ";
    field.selectionStart = 4;
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(state.draft).toBe("see `/Users/ada/Reports` "));
    expect(controller.dropNotice()).toBeNull();
  });

  it("a revoked grant's stale access entry no longer admits the path", async () => {
    useShell();
    // The grant to this machine was revoked, so `granted_computers` dropped
    // it — while `computer_access` still keeps the old key around.
    const revoked = {
      id: "b1",
      name: "Sage",
      computer: "p9",
      computer_access: { p1: {} },
      granted_computers: [],
    } as unknown as Bot;
    const { controller, state } = mountComposer({ bot: revoked, draft: "" });
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() =>
      expect(controller.dropNotice()).toBe("This Bot cannot access folders on this computer."),
    );
    expect(state.draft).toBe("");
  });

  it("a path that already carries a backtick stays bare", async () => {
    useShell({ resolve: async () => "/Users/ada/Re`ports" });
    const { controller, container, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "see ",
    });
    const field = container.querySelector("textarea");
    if (!field) throw new Error("no draft field");
    field.value = "see ";
    field.selectionStart = 4;
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(state.draft).toBe("see /Users/ada/Re`ports "));
  });

  it("a Group follows its mentions when deciding who can use the path", async () => {
    const shell = useShell();
    const bots = [namedBot("b1", "p1", "Al"), namedBot("b2", "p9", "Bo")];
    const first = mountComposer({ group: twoBotGroup, bots });
    first.controller.chooseMention({ kind: "bot", id: "b2", name: "Bo" });
    await waitFor(() => expect(first.controller.mentions()).toEqual(["b2"]));
    expect(first.state.draft).toBe("@Bo ");
    first.controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() =>
      expect(first.controller.dropNotice()).toBe(
        "This Bot cannot access folders on this computer.",
      ),
    );
    expect(shell.localComputerId).toHaveBeenCalled();
    expect(first.state.draft).toBe("@Bo ");

    // Naming the Bot on this machine instead turns the folder into its path.
    cleanup();
    const second = mountComposer({ group: twoBotGroup, bots });
    second.controller.chooseMention({ kind: "bot", id: "b1", name: "Al" });
    await waitFor(() => expect(second.controller.mentions()).toEqual(["b1"]));
    const field = second.container.querySelector("textarea");
    if (!field) throw new Error("no draft field");
    field.value = "@Al ";
    field.selectionStart = 5;
    second.controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(second.state.draft).toBe("@Al `/Users/ada/Reports` "));
    expect(second.controller.dropNotice()).toBeNull();
  });

  it("an unaddressed Group checks every Bot member before inserting", async () => {
    useShell({ localId: async () => null });
    const bots = [namedBot("b1", "p9", "Al"), namedBot("b2", "p9", "Bo")];
    const { controller, state } = mountComposer({ group: twoBotGroup, bots });
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() =>
      expect(controller.dropNotice()).toBe("This Bot cannot access folders on this computer."),
    );
    expect(state.draft).toBe("");
  });

  it("an empty file the entry API names as a file stays an attachment", async () => {
    useShell();
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const empty = new File([], "README", { type: "" });
    const { event, preventDefault } = dropItemsEvent([
      { file: empty, entry: { isDirectory: false } },
    ]);
    controller.onDrop(event);
    await waitFor(() =>
      expect(controller.attachments().map((attachment) => attachment.file)).toEqual([empty]),
    );
    expect(controller.dropNotice()).toBeNull();
    expect(state.draft).toBe("");
    expect(preventDefault).toHaveBeenCalled();
  });

  it("a directory entry becomes a folder path even when the item carries bytes", async () => {
    useShell();
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const folder = new File(["bytes"], "Reports", { type: "" });
    const { event } = dropItemsEvent([{ file: folder, entry: { isDirectory: true } }]);
    controller.onDrop(event);
    await waitFor(() => expect(state.draft).toBe("`/Users/ada/Reports` "));
    expect(controller.attachments()).toEqual([]);
  });

  it("replaces the selected text instead of inserting beside it", async () => {
    useShell();
    const { controller, container, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "replace this now",
    });
    const field = container.querySelector("textarea");
    if (!field) throw new Error("no draft field");
    field.value = "replace this now";
    field.selectionStart = 8;
    field.selectionEnd = 12;
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(state.draft).toBe("replace `/Users/ada/Reports` now"));
  });

  it("abandons a dropped folder when the reader leaves before the Bot check answers", async () => {
    let answer: (id: string | null) => void = () => {};
    const shell = useShell({
      localId: () =>
        new Promise<string | null>((resolve) => {
          answer = resolve;
        }),
    });
    const { controller, state, setRetiring } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
    });
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(shell.localComputerId).toHaveBeenCalled());
    flush(() => setRetiring(true));
    answer("p1");
    await Promise.resolve();
    await Promise.resolve();
    expect(shell.resolveDroppedFolderPath).not.toHaveBeenCalled();
    expect(state.draft).toBe("");
    expect(controller.dropNotice()).toBeNull();
  });

  it("abandons a dropped folder when the reader leaves before the shell answers", async () => {
    let answer: (path: string | null) => void = () => {};
    const shell = useShell({
      resolve: () =>
        new Promise<string | null>((resolve) => {
          answer = resolve;
        }),
    });
    const { controller, container, state, setRetiring } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "see ",
    });
    const field = container.querySelector("textarea");
    if (!field) throw new Error("no draft field");
    field.value = "see ";
    field.selectionStart = 4;
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(shell.resolveDroppedFolderPath).toHaveBeenCalled());
    flush(() => setRetiring(true));
    answer("/Users/ada/Reports");
    await Promise.resolve();
    await Promise.resolve();
    expect(state.draft).toBe("see ");
    expect(controller.dropNotice()).toBeNull();
  });

  it("clears the drop hint when the reader types, picks, or pastes", async () => {
    // Typing.
    const typed = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    typed.controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(typed.controller.dropNotice()).toContain("desktop app"));
    typed.controller.edit("hello");
    await waitFor(() => expect(typed.controller.dropNotice()).toBeNull());
    cleanup();

    // Picking a file.
    const picked = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    picked.controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(picked.controller.dropNotice()).toContain("desktop app"));
    const pickedFile = droppedFile();
    picked.controller.pick({
      currentTarget: { files: [pickedFile], value: "notes.txt" },
    } as unknown as Event);
    await waitFor(() => expect(picked.controller.dropNotice()).toBeNull());
    await waitFor(() =>
      expect(picked.controller.attachments().map((attachment) => attachment.file)).toEqual([
        pickedFile,
      ]),
    );
    cleanup();

    // Pasting a file.
    const pasted = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    pasted.controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(pasted.controller.dropNotice()).toContain("desktop app"));
    const pastedFile = droppedFile();
    pasted.controller.onPaste({
      clipboardData: { files: [pastedFile] },
      preventDefault: vi.fn(),
    } as unknown as ClipboardEvent);
    await waitFor(() => expect(pasted.controller.dropNotice()).toBeNull());
    await waitFor(() =>
      expect(pasted.controller.attachments().map((attachment) => attachment.file)).toEqual([
        pastedFile,
      ]),
    );
  });

  it("clears the drop hint when the reader sends", async () => {
    const { controller, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "hello",
    });
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(controller.dropNotice()).toContain("desktop app"));
    await controller.send();
    await waitFor(() => expect(controller.dropNotice()).toBeNull());
    expect(state.draft).toBe("");
  });

  it("names every Group Bot member when @all sits beside a mentioned Bot", async () => {
    useShell();
    const bots = [namedBot("b1", "p1", "Al"), namedBot("b2", "p9", "Bo")];
    const { controller, container, state } = mountComposer({ group: twoBotGroup, bots });
    controller.chooseMention({ kind: "bot", id: "b2", name: "Bo" });
    await waitFor(() => expect(controller.mentions()).toEqual(["b2"]));
    controller.chooseAllBots();
    await waitFor(() => expect(controller.allBots()).toBe(true));
    const field = container.querySelector("textarea");
    if (!field) throw new Error("no draft field");
    field.value = state.draft;
    field.selectionStart = state.draft.length;
    field.selectionEnd = state.draft.length;
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(state.draft).toContain("`/Users/ada/Reports`"));
    await waitFor(() => expect(controller.dropNotice()).toBeNull());
  });
});

describe("a send the connection cannot carry", () => {
  it("keeps the draft, shows the offline note, and clears it on edit or a real send", async () => {
    let blocked = true;
    const sent = vi.fn(async () => "sent" as const);
    const { controller, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "draft text",
      onSend: sent,
      sendBlockedOffline: () => blocked,
    });

    await controller.send();
    expect(sent).not.toHaveBeenCalled();
    expect(state.draft).toBe("draft text");
    expect(controller.sendNote()).toBe("offline");

    controller.edit("draft text edited");
    flush();
    expect(controller.sendNote()).toBeNull();
    expect(state.draft).toBe("draft text edited");

    await controller.send();
    expect(sent).not.toHaveBeenCalled();
    expect(controller.sendNote()).toBe("offline");

    blocked = false;
    await controller.send();
    expect(sent).toHaveBeenCalledTimes(1);
    expect(controller.sendNote()).toBeNull();
    expect(state.draft).toBe("");
  });
});

describe("the composer's quotes", () => {
  const quote: ChatQuote = {
    messageId: "m1",
    text: "A bell breaks the silence.\nThe sun rises.",
  };

  it("needs real content and sends an attachment-only quote as text plus a direct reply link", async () => {
    const sent = vi.fn(
      async (_text: string, _files: File[], _route?: MessageRoute) => "sent" as const,
    );
    const { controller, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      quote,
      quoteRevision: 4,
      onSend: sent,
    });

    expect(controller.canSend()).toBe(false);
    await controller.send();
    expect(sent).not.toHaveBeenCalled();

    const file = droppedFile();
    pickFiles(controller, [file]);
    expect(controller.canSend()).toBe(true);
    await controller.send();

    expect(sent).toHaveBeenCalledWith(
      "> A bell breaks the silence.\n> The sun rises.",
      [file],
      { replyTo: "m1" },
      undefined,
      undefined,
      expect.objectContaining({ signal: expect.any(AbortSignal) }),
    );
    expect(state.quote).toBeNull();
    expect(state.quoteRevision).toBe(5);
  });

  it("restores a refused quote but tracks the whole unconfirmed send outside the next draft", async () => {
    let outcome: SendOutcome = "failed";
    const sent = vi.fn(async () => outcome);
    const { controller, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "  explain  ",
      quote,
      quoteRevision: 2,
      onSend: sent,
    });

    await controller.send();
    expect(sent).toHaveBeenCalledWith(
      "> A bell breaks the silence.\n> The sun rises.\n\nexplain",
      [],
      { replyTo: "m1" },
    );
    expect(state.draft).toBe("  explain  ");
    expect(state.quote).toBe(quote);
    expect(state.quoteRevision).toBe(2);

    outcome = "unknown";
    await controller.send();
    expect(state.draft).toBe("");
    expect(controller.unconfirmed()?.text).toBe(
      "> A bell breaks the silence.\n> The sun rises.\n\nexplain",
    );
    expect(state.quote).toBeNull();
    expect(state.quoteRevision).toBe(3);
  });

  it("does not clear a newer quote or draft when an older send succeeds", async () => {
    let finish!: (outcome: SendOutcome) => void;
    const sent = vi.fn(
      () =>
        new Promise<SendOutcome>((resolve) => {
          finish = resolve;
        }),
    );
    const { controller, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "first",
      quote,
      quoteRevision: 1,
      onSend: sent,
    });
    const next: ChatQuote = { messageId: "m2", text: "A newer sentence." };

    const sending = controller.send();
    controller.quoteSelection(next);
    controller.edit("second");
    finish("sent");
    await sending;

    expect(state.quote).toBe(next);
    expect(state.quoteRevision).toBe(2);
    expect(state.draft).toBe("second");
  });

  it("restores the saved caret and draft, with one undo for a replacement", async () => {
    const { controller, container, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "hello world",
      quote,
      quoteRevision: 1,
    });
    const field = container.querySelector("textarea");
    if (!field) throw new Error("no draft field");
    field.value = state.draft;
    field.focus();
    field.setSelectionRange(5, 5);
    field.dispatchEvent(new Event("select", { bubbles: true }));
    // The browser can reset the offsets when a native selection moves outside
    // the editor; the quote action must still return to the saved caret.
    field.blur();
    field.setSelectionRange(0, 0);
    const next: ChatQuote = { messageId: "m2", text: "A newer sentence." };

    controller.quoteSelection(next);
    await Promise.resolve();

    expect(state.draft).toBe("hello world");
    expect(state.quote).toBe(next);
    expect(document.activeElement).toBe(field);
    expect(field.selectionStart).toBe(5);
    expect(controller.quoteUndo()).not.toBeNull();

    controller.restoreQuote();
    await Promise.resolve();
    expect(state.quote).toEqual(quote);
    expect(state.quoteRevision).toBe(3);
    expect(state.draft).toBe("hello world");
    expect(field.selectionStart).toBe(5);
    expect(controller.quoteUndo()).toBeNull();
  });
});

describe("the composer's pending attachments", () => {
  const originalCreateObjectURL = Object.getOwnPropertyDescriptor(URL, "createObjectURL");
  const originalRevokeObjectURL = Object.getOwnPropertyDescriptor(URL, "revokeObjectURL");

  afterEach(() => {
    if (originalCreateObjectURL) {
      Object.defineProperty(URL, "createObjectURL", originalCreateObjectURL);
    } else {
      Reflect.deleteProperty(URL, "createObjectURL");
    }
    if (originalRevokeObjectURL) {
      Object.defineProperty(URL, "revokeObjectURL", originalRevokeObjectURL);
    } else {
      Reflect.deleteProperty(URL, "revokeObjectURL");
    }
    cleanup();
  });

  it("collects multiple picked, dropped, and pasted files in order", () => {
    const { controller } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const picked = [
      new File(["a"], "a.txt", { type: "text/plain" }),
      new File(["b"], "b.txt", { type: "text/plain" }),
    ];
    pickFiles(controller, picked);
    const dropped = [
      new File(["c"], "c.txt", { type: "text/plain" }),
      new File(["d"], "d.txt", { type: "text/plain" }),
    ];
    controller.onDrop(dropEvent(dropped).event);
    flush();
    const pasted = [new File(["e"], "e.txt", { type: "text/plain" })];
    expect(pasteFiles(controller, pasted)).toHaveBeenCalled();

    expect(controller.attachments().map((attachment) => attachment.file.name)).toEqual([
      "a.txt",
      "b.txt",
      "c.txt",
      "d.txt",
      "e.txt",
    ]);
    expect(new Set(controller.attachments().map((attachment) => attachment.id)).size).toBe(5);
  });

  it("keeps a truly empty typed file as an attachment while an untyped zero-byte drop stays a folder", async () => {
    const { controller } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const emptyFile = new File([], "empty.txt", { type: "text/plain" });
    controller.onDrop(dropEvent([emptyFile]).event);
    flush();
    await waitFor(() => expect(controller.attachments()[0]?.file).toBe(emptyFile));
    expect(controller.dropNotice()).toBeNull();

    controller.onDrop(dropEvent([droppedFolder("Reports")]).event);
    await waitFor(() => expect(controller.dropNotice()).not.toBeNull());
    expect(controller.attachments().map((attachment) => attachment.file.name)).toEqual([
      "empty.txt",
    ]);
  });

  it("caps the pending attachments at ten and announces the limit", () => {
    const { controller } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const files = Array.from(
      { length: 12 },
      (_, index) => new File(["x"], `file-${index}.txt`, { type: "text/plain" }),
    );
    pickFiles(controller, files);
    expect(controller.attachments().map((attachment) => attachment.file.name)).toEqual(
      files.slice(0, 10).map((file) => file.name),
    );
    expect(controller.attachmentNotice()).toContain("up to 10 files");

    controller.removeAttachment(controller.attachments()[0]?.id ?? "");
    flush();
    expect(controller.attachmentNotice()).toBeNull();
    pickFiles(controller, files.slice(10));
    expect(controller.attachments()).toHaveLength(10);
    expect(controller.attachmentNotice()).toContain("up to 10 files");
  });

  it("sends every pending file and clears the strip after success", async () => {
    const sent: File[][] = [];
    const { controller, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "hi",
      onSend: async (_text, files) => {
        sent.push(files);
        return "sent";
      },
    });
    const files = [
      new File(["a"], "a.txt", { type: "text/plain" }),
      new File(["b"], "b.txt", { type: "text/plain" }),
      new File(["c"], "c.txt", { type: "text/plain" }),
    ];
    pickFiles(controller, files);
    await controller.send();
    await waitFor(() => expect(sent).toHaveLength(1));
    expect(sent[0]?.map((file) => file.name)).toEqual(["a.txt", "b.txt", "c.txt"]);
    expect(controller.attachments()).toEqual([]);
    expect(state.draft).toBe("");
  });

  it("restores every attachment and the text when the send fails", async () => {
    let outcome: SendOutcome = "failed";
    const { controller, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "hi",
      onSend: async () => outcome,
    });
    pickFiles(controller, [
      new File(["a"], "a.txt", { type: "text/plain" }),
      new File(["b"], "b.txt", { type: "text/plain" }),
    ]);
    const ids = controller.attachments().map((attachment) => attachment.id);
    await controller.send();
    await waitFor(() => expect(controller.attachments()).toHaveLength(2));
    expect(controller.attachments().map((attachment) => attachment.id)).toEqual(ids);
    expect(state.draft).toBe("hi");

    outcome = "sent";
    await controller.send();
    await waitFor(() => expect(controller.attachments()).toEqual([]));
    expect(state.draft).toBe("");
  });

  it("revokes image object URLs on removal and unmount", () => {
    const create = vi.fn(() => "blob:image");
    const revoke = vi.fn();
    Object.defineProperty(URL, "createObjectURL", { configurable: true, value: create });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revoke });

    const first = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    pickFiles(first.controller, [
      new File(["x"], "photo.png", { type: "image/png" }),
      new File(["y"], "second.png", { type: "image/png" }),
    ]);
    expect(create).toHaveBeenCalledTimes(2);
    const removed = first.controller.attachments()[0];
    first.controller.removeAttachment(removed?.id ?? "");
    flush();
    expect(revoke).toHaveBeenCalledWith("blob:image");
    expect(first.controller.attachments()).toHaveLength(1);

    first.unmount();
    expect(revoke).toHaveBeenCalledTimes(2);
  });

  it("keeps a stashed Thread image live through failure and revokes it after success", async () => {
    const create = vi.fn(() => "blob:image");
    const revoke = vi.fn();
    Object.defineProperty(URL, "createObjectURL", { configurable: true, value: create });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revoke });
    const [slot, setSlot] = createSignal<ComposerContextSlot | undefined>(undefined);
    let generation = 0;
    let fieldRevision = 0;
    const published: Array<{ revoke?: boolean } | undefined> = [];
    const keep: ComposerContextKeep = {
      current: () => slot(),
      publish: (field, value, base, options) => {
        if (field === "attachments") published.push(options);
        const current = slot();
        if ((current?.revisions[field] ?? 0) !== base) return null;
        generation += 1;
        fieldRevision += 1;
        setSlot({
          context: {
            ...(current?.context ?? {
              attachments: [],
              mentions: [],
              allBots: false,
              reply: null,
            }),
            [field]: value,
          } as ComposerContext,
          generation,
          revisions: {
            ...(current?.revisions ?? { attachments: 0, mentions: 0, allBots: 0, reply: 0 }),
            [field]: fieldRevision,
          },
        });
        return { generation, revision: fieldRevision };
      },
    };
    let outcome: SendOutcome = "failed";
    const { controller } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "hi",
      keep,
      onSend: async () => outcome,
    });
    pickFiles(controller, [new File(["x"], "photo.png", { type: "image/png" })]);
    const sent = controller.attachments()[0];
    published.length = 0;

    await controller.send();
    expect(revoke).not.toHaveBeenCalled();
    expect(controller.attachments()[0]).toBe(sent);
    expect(controller.attachments()[0]?.previewUrl).toBe("blob:image");
    expect(published).toEqual([{ revoke: false }, { revoke: false }]);

    outcome = "sent";
    await controller.send();
    expect(revoke).toHaveBeenCalledTimes(1);
    expect(revoke).toHaveBeenCalledWith("blob:image");
  });

  it("revokes a sent image when the delivery outcome is unknown", async () => {
    const revoke = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      value: vi.fn(() => "blob:unknown"),
    });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revoke });
    const { controller, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "hi",
      onSend: async () => "unknown",
    });
    pickFiles(controller, [new File(["x"], "photo.png", { type: "image/png" })]);

    await controller.send();

    expect(controller.attachments()).toEqual([]);
    expect(state.draft).toBe("");
    expect(revoke).toHaveBeenCalledTimes(1);
    expect(revoke).toHaveBeenCalledWith("blob:unknown");
  });

  it("releases a late failed restore instead of replacing a newer Thread slot", async () => {
    const revoke = vi.fn();
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      value: vi.fn(() => "blob:old"),
    });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revoke });
    const [slot, setSlot] = createSignal<ComposerContextSlot | undefined>(undefined);
    let generation = 0;
    let fieldRevision = 0;
    const keep: ComposerContextKeep = {
      current: () => slot(),
      publish: (field, value, base) => {
        const current = slot();
        if ((current?.revisions[field] ?? 0) !== base) return null;
        generation += 1;
        fieldRevision += 1;
        setSlot({
          context: {
            ...(current?.context ?? {
              attachments: [],
              mentions: [],
              allBots: false,
              reply: null,
            }),
            [field]: value,
          } as ComposerContext,
          generation,
          revisions: {
            ...(current?.revisions ?? { attachments: 0, mentions: 0, allBots: 0, reply: 0 }),
            [field]: fieldRevision,
          },
        });
        return { generation, revision: fieldRevision };
      },
    };
    let answer!: (outcome: SendOutcome) => void;
    const mounted = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "hi",
      keep,
      onSend: () =>
        new Promise<SendOutcome>((resolve) => {
          answer = resolve;
        }),
    });
    pickFiles(mounted.controller, [new File(["x"], "old.png", { type: "image/png" })]);
    const sending = mounted.controller.send();
    mounted.unmount();

    const newer: PendingAttachment = {
      id: "newer",
      file: new File(["y"], "new.png", { type: "image/png" }),
      previewUrl: "blob:new",
    };
    setSlot({
      context: { attachments: [newer], mentions: [], allBots: false, reply: null },
      generation: 2,
      revisions: { attachments: 3, mentions: 0, allBots: 0, reply: 0 },
    });
    answer("failed");
    await sending;

    expect(revoke).toHaveBeenCalledTimes(1);
    expect(revoke).toHaveBeenCalledWith("blob:old");
    expect(slot()?.context.attachments).toEqual([newer]);
  });

  it("keeps a Thread composer's attachments across a slot switch", () => {
    const [slot, setSlot] = createSignal<ComposerContextSlot | undefined>(undefined);
    let generation = 0;
    let fieldRevision = 0;
    const keep: ComposerContextKeep = {
      current: () => slot(),
      publish: (field, value, base) => {
        const current = slot();
        if ((current?.revisions[field] ?? 0) !== base) return null;
        generation += 1;
        fieldRevision += 1;
        const previous = current?.context ?? {
          attachments: [],
          mentions: [],
          allBots: false,
          reply: null,
        };
        setSlot({
          context: { ...previous, [field]: value } as ComposerContext,
          generation,
          revisions: {
            ...(current?.revisions ?? { attachments: 0, mentions: 0, allBots: 0, reply: 0 }),
            [field]: fieldRevision,
          },
        });
        return { generation, revision: fieldRevision };
      },
    };
    const first = mountComposer({ bot: namedBot("b1", "p1", "Sage"), keep });
    pickFiles(first.controller, [new File(["a"], "a.txt", { type: "text/plain" })]);
    const kept = slot()?.context.attachments[0];
    expect(kept).toBeTruthy();
    first.unmount();

    const second = mountComposer({ bot: namedBot("b1", "p1", "Sage"), keep });
    expect(second.controller.attachments().map((attachment) => attachment.id)).toEqual([kept?.id]);
  });

  it("references an oversized dropped file by local path in the desktop app", async () => {
    const resolveFile = vi.fn(async () => "/Users/ada/H/listening-exam.mp3");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        localComputerId: vi.fn(async () => "p1"),
        resolveDroppedFolderPath: vi.fn(async () => null),
        resolveDroppedFilePath: resolveFile,
      },
    });
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const big = new File(["audio"], "listening-exam.mp3", { type: "audio/mpeg" });
    Object.defineProperty(big, "size", { value: 120_000_000 });
    const event = {
      shiftKey: false,
      preventDefault: vi.fn(),
      dataTransfer: {
        files: [big],
        items: [{ webkitGetAsEntry: () => ({ isDirectory: false }), getAsFile: () => big }],
      },
    } as unknown as DragEvent;

    controller.onDrop(event);
    await waitFor(() => expect(state.draft).toBe("`/Users/ada/H/listening-exam.mp3` "));
    expect(resolveFile).toHaveBeenCalledWith(big);
    expect(controller.attachments()).toEqual([]);
    expect(controller.dropNotice()).toBe(
      "“listening-exam.mp3” is over the 100 MB limit, so its local path on this computer was referenced instead.",
    );
  });

  it("references an oversized picked or pasted file by local path in the desktop app", async () => {
    const resolveFile = vi
      .fn()
      .mockResolvedValueOnce("/Users/ada/H/listening-exam.mp3")
      .mockResolvedValueOnce("/Users/ada/H/recording.wav");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        localComputerId: vi.fn(async () => "p1"),
        resolveDroppedFolderPath: vi.fn(async () => null),
        resolveDroppedFilePath: resolveFile,
      },
    });
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const picked = new File(["audio"], "listening-exam.mp3", { type: "audio/mpeg" });
    Object.defineProperty(picked, "size", { value: 120_000_000 });
    pickFiles(controller, [picked]);
    await waitFor(() => expect(state.draft).toBe("`/Users/ada/H/listening-exam.mp3` "));
    expect(controller.attachments()).toEqual([]);
    expect(controller.attachmentError()).toBeNull();

    const pasted = new File(["audio"], "recording.wav", { type: "audio/wav" });
    Object.defineProperty(pasted, "size", { value: 150_000_000 });
    controller.onPaste({
      preventDefault: vi.fn(),
      clipboardData: { files: [pasted] },
    } as unknown as ClipboardEvent);
    await waitFor(() => expect(state.draft).toContain("`/Users/ada/H/recording.wav`"));
    expect(state.draft).toContain("`/Users/ada/H/listening-exam.mp3`");
    expect(resolveFile).toHaveBeenCalledTimes(2);
    expect(controller.attachments()).toEqual([]);
  });

  it("references any dropped file by local path when Shift is held in the desktop app", async () => {
    const resolveFile = vi.fn(async () => "H:\\9班cz听前文本理解.pptx");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        localComputerId: vi.fn(async () => "p1"),
        resolveDroppedFolderPath: vi.fn(async () => null),
        resolveDroppedFilePath: resolveFile,
      },
    });
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const small = new File(["pptx"], "9班cz听前文本理解.pptx");
    const event = {
      shiftKey: true,
      preventDefault: vi.fn(),
      dataTransfer: {
        files: [small],
        items: [{ webkitGetAsEntry: () => ({ isDirectory: false }), getAsFile: () => small }],
      },
    } as unknown as DragEvent;

    controller.onDrop(event);
    await waitFor(() => expect(state.draft).toBe("`H:\\9班cz听前文本理解.pptx` "));
    expect(resolveFile).toHaveBeenCalledWith(small);
    expect(controller.attachments()).toEqual([]);
    expect(controller.dropNotice()).toBe("Referenced local file path on this computer.");
  });

  it("shows the desktop Shift+Drop drag hint only when an addressed Bot runs on this computer", () => {
    Reflect.deleteProperty(window, "nehaDesktop");
    const browser = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      localComputerId: "p1",
    });
    expect(browser.controller.desktopDragFileHint()).toBe(false);
    browser.unmount();

    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        resolveDroppedFilePath: vi.fn(async () => null),
      },
    });
    const local = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      localComputerId: "p1",
    });
    expect(local.controller.desktopDragFileHint()).toBe(true);
    local.unmount();

    const remote = mountComposer({
      bot: namedBot("b1", "p2", "Sage"),
      localComputerId: "p1",
    });
    expect(remote.controller.desktopDragFileHint()).toBe(false);
    remote.unmount();
  });

  it("attaches normal files and references oversized files by local path in a mixed drop", async () => {
    const resolveFile = vi.fn(async () => "/Users/ada/huge.mp3");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        localComputerId: vi.fn(async () => "p1"),
        resolveDroppedFolderPath: vi.fn(async () => null),
        resolveDroppedFilePath: resolveFile,
      },
    });
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const small = new File(["notes"], "notes.txt", { type: "text/plain" });
    const big = new File(["audio"], "huge.mp3", { type: "audio/mpeg" });
    Object.defineProperty(big, "size", { value: 120_000_000 });
    const event = {
      shiftKey: false,
      preventDefault: vi.fn(),
      dataTransfer: {
        files: [small, big],
        items: [
          { webkitGetAsEntry: () => ({ isDirectory: false }), getAsFile: () => small },
          { webkitGetAsEntry: () => ({ isDirectory: false }), getAsFile: () => big },
        ],
      },
    } as unknown as DragEvent;

    controller.onDrop(event);
    await waitFor(() => expect(state.draft).toBe("`/Users/ada/huge.mp3` "));
    expect(resolveFile).toHaveBeenCalledTimes(1);
    expect(resolveFile).toHaveBeenCalledWith(big);
    expect(controller.attachments().map((item) => item.file.name)).toEqual(["notes.txt"]);
  });

  it("rejects browser oversized files immediately inline while keeping valid files, and never uploads on Shift drop", async () => {
    Reflect.deleteProperty(window, "nehaDesktop");
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const valid = new File(["notes"], "notes.txt", { type: "text/plain" });
    const big = new File(["audio"], "huge.mp3", { type: "audio/mpeg" });
    Object.defineProperty(big, "size", { value: 142_000_000 });
    flush(() =>
      controller.onDrop({
        shiftKey: false,
        preventDefault: vi.fn(),
        dataTransfer: {
          files: [valid, big],
          items: [
            { webkitGetAsEntry: () => ({ isDirectory: false }), getAsFile: () => valid },
            { webkitGetAsEntry: () => ({ isDirectory: false }), getAsFile: () => big },
          ],
        },
      } as unknown as DragEvent),
    );
    expect(controller.attachments().map((item) => item.file.name)).toEqual(["notes.txt"]);
    expect(controller.attachmentError()).toContain("huge.mp3");
    expect(controller.attachmentError()).toContain("142 MB");
    expect(controller.attachmentError()).toContain("100 MB");
    expect(state.draft).toBe("");
    flush(() => controller.dismissAttachmentError());
    expect(controller.attachmentError()).toBeNull();
    flush(() => controller.setAttachments([]));

    const small = new File(["notes"], "notes.txt", { type: "text/plain" });
    controller.onDrop({
      shiftKey: true,
      preventDefault: vi.fn(),
      dataTransfer: {
        files: [small],
        items: [{ webkitGetAsEntry: () => ({ isDirectory: false }), getAsFile: () => small }],
      },
    } as unknown as DragEvent);
    await waitFor(() =>
      expect(controller.dropNotice()).toBe(
        "To reference a file by local path, drag it into the Neha desktop app or paste its path.",
      ),
    );
    expect(controller.attachments()).toEqual([]);
  });

  it("keeps the draft and attachments intact when an in-flight upload is cancelled", async () => {
    let capturedSignal: AbortSignal | undefined;
    const { controller, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "Please transcribe this audio",
      onSend: (_text, _files, _route, _mode, _onSent, options) => {
        capturedSignal = options?.signal;
        return new Promise<SendOutcome>((resolve) => {
          options?.signal?.addEventListener("abort", () => resolve("failed"));
        });
      },
    });
    const audio = new File(["audio"], "listening.mp3", { type: "audio/mpeg" });
    pickFiles(controller, [audio]);
    let sending!: Promise<void>;
    flush(() => {
      sending = controller.send();
    });
    expect(controller.uploading()).toBe(true);

    controller.cancelUpload();
    expect(capturedSignal?.aborted).toBe(true);
    await sending;
    flush();
    expect(controller.uploading()).toBe(false);
    expect(state.draft).toBe("Please transcribe this audio");
    expect(controller.attachments().map((item) => item.file.name)).toEqual(["listening.mp3"]);
    expect(controller.sendFailure()).toBeNull();
    expect(controller.attachmentError()).toBeNull();
  });

  it("clears file_too_large when removing the offending file or when props.error becomes unrelated", async () => {
    const { formatBytes } = await import("@/shared/api");
    const { t } = await import("@/shared/i18n");
    const big = new File(["payload"], "report.bin", { type: "application/octet-stream" });
    const proxyError = t("error.fileRejectedByProxy", {
      name: big.name,
      size: formatBytes(big.size),
    });

    // 1. Removing the offending file clears sendFailure and dismisses the matching error
    //    so the parent Banner does not bounce back.
    const first = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      onSend: async () => {
        first.setError(proxyError);
        return "failed";
      },
    });
    pickFiles(first.controller, [big]);
    await first.controller.send();
    flush();
    expect(first.controller.sendFailure()).toBe("file_too_large");

    const id = first.controller.attachments()[0]?.id ?? "";
    flush(() => first.controller.removeAttachment(id));
    expect(first.controller.sendFailure()).toBeNull();
    expect(first.controller.dismissedError()).toBe(proxyError);
    first.unmount();

    // 2. When props.error changes to an unrelated error, sendFailure clears without
    //    dismissing the new error so the parent Banner can show it.
    const second = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      onSend: async () => {
        second.setError(proxyError);
        return "failed";
      },
    });
    pickFiles(second.controller, [big]);
    await second.controller.send();
    flush();
    expect(second.controller.sendFailure()).toBe("file_too_large");

    flush(() => second.setError("Connection lost."));
    expect(second.controller.sendFailure()).toBeNull();
    expect(second.controller.dismissedError()).toBeNull();
    second.unmount();

    // 3. If failed attachments are not restored into the composer (e.g. a newer
    //    Thread slot replaced them), sendFailure does not latch file_too_large.
    const [slot, setSlot] = createSignal<ComposerContextSlot | undefined>(undefined);
    let generation = 0;
    let fieldRevision = 0;
    const keep: ComposerContextKeep = {
      current: () => slot(),
      publish: (field, value, base) => {
        const current = slot();
        if ((current?.revisions[field] ?? 0) !== base) return null;
        generation += 1;
        fieldRevision += 1;
        setSlot({
          context: {
            ...(current?.context ?? {
              attachments: [],
              mentions: [],
              allBots: false,
              reply: null,
            }),
            [field]: value,
          } as ComposerContext,
          generation,
          revisions: {
            ...(current?.revisions ?? { attachments: 0, mentions: 0, allBots: 0, reply: 0 }),
            [field]: fieldRevision,
          },
        });
        return { generation, revision: fieldRevision };
      },
    };
    let resolveSend!: (outcome: SendOutcome) => void;
    const third = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      keep,
      onSend: () =>
        new Promise<SendOutcome>((resolve) => {
          resolveSend = resolve;
        }),
    });
    pickFiles(third.controller, [big]);
    const sending = third.controller.send();
    const replacement: PendingAttachment = {
      id: "replacement",
      file: new File(["ok"], "other.txt", { type: "text/plain" }),
      previewUrl: null,
    };
    setSlot({
      context: { attachments: [replacement], mentions: [], allBots: false, reply: null },
      generation: 99,
      revisions: { attachments: 99, mentions: 0, allBots: 0, reply: 0 },
    });
    flush();
    third.setError(proxyError);
    resolveSend("failed");
    await sending;
    flush();
    expect(third.controller.sendFailure()).not.toBe("file_too_large");
    third.unmount();
  });

  it("renders Composer upload progress as an accessible progressbar linked to its label", async () => {
    const ComposerComponent = (await import("./Composer")).default;
    const { createChatStatus } = await import("./status");
    vi.useFakeTimers();
    try {
      let resolveSend!: (outcome: SendOutcome) => void;
      const file = new File(["audio"], "clip.mp3", { type: "audio/mpeg" });
      let controller!: ComposerController;
      const view = render(() => {
        const bot = namedBot("b1", "p1", "Sage");
        const viewProps = {
          account,
          bot,
          bots: [bot],
          chat: null,
          group: null,
          users: [] as User[],
          models: [],
          providers: [],
          vendors: [],
          groups: [],
          submitting: false,
          draft: "",
          edits: 0,
          mobile: false,
          busy: false,
          canStop: false,
          inFlightMode: "steer" as const,
          error: null,
          onDraft: () => {},
          onEdit: () => {},
          onSend: (
            _text: string,
            _files: File[],
            _route?: MessageRoute,
            _mode?: import("@/shared/api").InFlightMode,
            _onSent?: (message: string) => void,
            options?: import("@/shared/api").SendOptions,
          ) => {
            options?.onUploadProgress?.({ index: 1, total: 1, name: "clip.mp3", percent: 45 });
            return new Promise<SendOutcome>((resolve) => {
              resolveSend = resolve;
            });
          },
          commands: { command: vi.fn() } as never,
        };
        const identity = createChatIdentity(viewProps);
        const status = createChatStatus(
          {
            ...viewProps,
            messages: [],
            approvals: [],
            groupApprovals: [],
            credentials: [],
            questions: {},
            status: "idle",
            activity: null,
            activities: [],
            queue: null,
            waiting: null,
            waitingRun: null,
            stopped: null,
            computer: null,
            computers: [],
            retiring: false,
          } as never,
          identity,
        );
        controller = createComposer(
          viewProps,
          identity,
          () => {},
          viewProps.onSend,
          () => false,
        );
        return (
          <ChatViewProvider value={chatPortsFromFlat(viewProps)}>
            <ComposerComponent
              identity={identity}
              status={status}
              composer={controller}
              submitting={false}
            />
          </ChatViewProvider>
        );
      });

      pickFiles(controller, [file]);
      const sending = controller.send();
      await vi.advanceTimersByTimeAsync(350);
      flush();

      const progressbar = view.getByRole("progressbar");
      expect(progressbar.getAttribute("aria-valuemin")).toBe("0");
      expect(progressbar.getAttribute("aria-valuemax")).toBe("100");
      expect(progressbar.getAttribute("aria-valuenow")).toBe("45");
      expect(progressbar.getAttribute("aria-label")).toBe("Uploading 1/1 · 45%");
      expect(view.getByText("Uploading 1/1 · 45%")).toBeTruthy();
      expect(view.getByRole("button", { name: "Cancel" })).toBeTruthy();
      expect(view.getByRole<HTMLButtonElement>("button", { name: /clip\.mp3/ }).disabled).toBe(
        true,
      );
      expect(view.queryByRole("button", { name: /^Remove / })).toBeNull();

      resolveSend("sent");
      await sending;
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("isImageFile", () => {
  it("recognizes common image suffixes when the browser supplies no image MIME", () => {
    for (const name of ["photo.png", "scan.JPG", "shot.jpeg", "anim.gif", "page.webp"]) {
      expect(isImageFile(new File(["x"], name, { type: "" })), name).toBe(true);
      expect(
        isImageFile(new File(["x"], name, { type: "application/octet-stream" })),
        `${name} octet-stream`,
      ).toBe(true);
    }
    expect(isImageFile(new File(["x"], "photo.png", { type: "image/png" }))).toBe(true);
    expect(isImageFile(new File(["x"], "notes.txt", { type: "text/plain" }))).toBe(false);
    expect(isImageFile(new File(["x"], "notes.txt", { type: "" }))).toBe(false);
    expect(isImageFile(new File(["x"], "photo.png", { type: "text/plain" }))).toBe(false);
  });
});

describe("useComposerFit", () => {
  it("tracks multi-line drafts for a mobile Thread composer inside .chat--group without .composer--group", async () => {
    const media = stubMatchMedia({ width: 390 });
    const [draft, setDraft] = createSignal("");
    let multiline: (() => boolean) | undefined;
    let textarea: HTMLTextAreaElement | undefined;
    let form: HTMLFormElement | undefined;
    let scrollHeight = 24;

    render(() => {
      const [formEl, setFormEl] = createSignal<HTMLFormElement>();
      const [inputEl, setInputEl] = createSignal<HTMLTextAreaElement>();
      multiline = useComposerFit({
        draft,
        form: formEl,
        input: inputEl,
        scope: () => "group",
      });
      return (
        <section class="chat chat--group">
          <form
            class="composer"
            ref={(el) => {
              form = el;
              setFormEl(el);
            }}
          >
            <textarea
              ref={(el) => {
                textarea = el;
                Object.defineProperty(el, "clientHeight", { configurable: true, get: () => 24 });
                Object.defineProperty(el, "scrollHeight", {
                  configurable: true,
                  get: () => scrollHeight,
                });
                setInputEl(el);
              }}
            />
          </form>
        </section>
      );
    });

    expect(form?.classList.contains("composer--group")).toBe(false);
    expect(textarea).toBeTruthy();
    expect(multiline?.()).toBe(false);

    // Single-line draft fits without switching to multi-line.
    flush(() => setDraft("short reply"));
    await Promise.resolve();
    flush();
    expect(multiline?.()).toBe(false);

    // Explicit newline switches to multi-line.
    flush(() => setDraft("line one\nline two"));
    await waitFor(() => expect(multiline?.()).toBe(true));

    // Wrapped single-line draft switches to multi-line based on measured scrollHeight.
    scrollHeight = 52;
    flush(() => setDraft("a much longer single-line reply that wraps in the thread composer"));
    await waitFor(() => expect(multiline?.()).toBe(true));

    // Clearing the draft collapses back to single-line.
    scrollHeight = 24;
    flush(() => setDraft(""));
    await waitFor(() => expect(multiline?.()).toBe(false));

    // Desktop width (> 900px) keeps multiline disabled even with a newline.
    flush(() => media.setWidth(1200));
    flush(() => setDraft("line one\nline two"));
    await Promise.resolve();
    flush();
    expect(multiline?.()).toBe(false);
  });
});

describe("the composer's Phase 1 attachment safety", () => {
  it("marks unsafe image formats by attachment id without changing the files sent", async () => {
    const originalCreate = Object.getOwnPropertyDescriptor(URL, "createObjectURL");
    const originalRevoke = Object.getOwnPropertyDescriptor(URL, "revokeObjectURL");
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      value: vi.fn(() => "blob:safe-preview"),
    });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: vi.fn() });
    try {
      const sent: string[][] = [];
      const { controller } = mountComposer({
        bot: namedBot("b1", "p1", "Sage"),
        draft: "send these",
        onSend: async (_text, files) => {
          sent.push(files.map((file) => file.name));
          return "sent";
        },
      });
      const pngFile = new File(["png"], "photo.png", { type: "image/png" });
      const heicFile = new File(["heic"], "camera.heic", { type: "image/heic" });
      const svgFile = new File(["svg"], "diagram.svg", { type: "image/svg+xml" });
      const textFile = new File(["text"], "notes.txt", { type: "text/plain" });
      pickFiles(controller, [pngFile, heicFile, svgFile, textFile]);
      const attachments = controller.attachments();
      expect(attachments.map((entry) => entry.file.name)).toEqual([
        "photo.png",
        "camera.heic",
        "diagram.svg",
        "notes.txt",
      ]);
      const [png, heic, svg, text] = attachments as [
        PendingAttachment,
        PendingAttachment,
        PendingAttachment,
        PendingAttachment,
      ];
      expect(png.previewUrl).toBeTypeOf("string");
      expect(heic.previewUrl).toBeNull();
      expect(svg.previewUrl).toBeNull();
      expect(text.previewUrl).toBeNull();
      expect(controller.brokenPreviewIds().has(png.id)).toBe(false);
      expect(controller.brokenPreviewIds().has(heic.id)).toBe(true);
      expect(controller.brokenPreviewIds().has(svg.id)).toBe(true);
      expect(controller.brokenPreviewIds().has(text.id)).toBe(false);

      flush(() => controller.markBrokenPreview(png.id));
      expect(controller.brokenPreviewIds().has(png.id)).toBe(true);
      flush(() => controller.removeAttachment(png.id));
      expect(controller.brokenPreviewIds().has(png.id)).toBe(false);
      expect(controller.brokenPreviewIds().has(heic.id)).toBe(true);

      await controller.send();
      expect(sent).toEqual([["camera.heic", "diagram.svg", "notes.txt"]]);
      expect(controller.attachments()).toEqual([]);
      expect(controller.brokenPreviewIds().size).toBe(0);
    } finally {
      if (originalCreate) Object.defineProperty(URL, "createObjectURL", originalCreate);
      else Reflect.deleteProperty(URL, "createObjectURL");
      if (originalRevoke) Object.defineProperty(URL, "revokeObjectURL", originalRevoke);
      else Reflect.deleteProperty(URL, "revokeObjectURL");
    }
  });

  it("does not let a late older send failure overwrite the next draft", async () => {
    let resolveFirst!: (outcome: SendOutcome) => void;
    let resolveSecond!: (outcome: SendOutcome) => void;
    let calls = 0;
    const { controller, state } = mountComposer({
      bot: namedBot("b1", "p1", "Sage"),
      draft: "first",
      onSend: () =>
        new Promise<SendOutcome>((resolve) => {
          calls += 1;
          if (calls === 1) resolveFirst = resolve;
          else resolveSecond = resolve;
        }),
    });
    const first = controller.send();
    controller.edit("second");
    const second = controller.send();
    resolveSecond("sent");
    await second;
    flush();
    expect(state.draft).toBe("");
    resolveFirst("failed");
    await first;
    flush();
    expect(state.draft).toBe("");
  });
});
