import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Group, SendOutcome, User } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { createChatIdentity } from "./identity";
import { type ComposerController, createComposer } from "./useComposer";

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
  state: { draft: string };
  setRetiring: (leaving: boolean) => void;
}

function mountComposer(
  options: { bot?: Bot | null; group?: Group | null; bots?: Bot[]; draft?: string } = {},
): Mount {
  const state = { draft: options.draft ?? "" };
  const [retiring, setRetiring] = createSignal(false);
  const viewProps: Parameters<typeof createComposer>[0] = {
    bot: options.bot ?? null,
    group: options.group ?? null,
    submitting: false,
    draft: state.draft,
    edits: 0,
    get retiring() {
      return retiring();
    },
    onDraft: (text) => {
      state.draft = text;
      viewProps.draft = text;
    },
    onEdit: (text) => {
      state.draft = text;
      viewProps.draft = text;
    },
    onSend: async () => "sent" as SendOutcome,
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
    controller = createComposer(viewProps, identity, () => {});
    return <textarea ref={controller.setComposer} />;
  });
  if (!controller) throw new Error("the composer did not mount");
  return { controller, container: view.container, state, setRetiring };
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
  it("a browser turns a dropped folder into one calm hint, never an attachment", async () => {
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const { event, preventDefault } = dropEvent([droppedFolder()]);
    controller.onDrop(event);
    await waitFor(() => expect(controller.dropNotice()).toContain("desktop app"));
    expect(preventDefault).toHaveBeenCalled();
    expect(controller.attachment()).toBeNull();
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
    expect(controller.attachment()).toBeNull();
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
    expect(controller.attachment()).toBeNull();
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
    expect(controller.attachment()).toBeNull();
  });

  it("says the same in Chinese", async () => {
    setLocale("zh-CN");
    useShell({ localId: async () => null });
    const { controller } = mountComposer({ bot: namedBot("b1", "p9", "Sage") });
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() =>
      expect(controller.dropNotice()).toBe("当前助手无法访问这台电脑上的文件夹。"),
    );
  });

  it("a folder the shell cannot resolve stays a hint", async () => {
    useShell({ resolve: async () => null });
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    controller.onDrop(dropEvent([droppedFolder()]).event);
    await waitFor(() => expect(controller.dropNotice()).toContain("paste its path"));
    expect(state.draft).toBe("");
    expect(controller.attachment()).toBeNull();
  });

  it("a plain file still rides along as the attachment", async () => {
    useShell();
    const { controller, state } = mountComposer({ bot: namedBot("b1", "p1", "Sage") });
    const file = droppedFile();
    const { event, preventDefault } = dropEvent([file]);
    controller.onDrop(event);
    await waitFor(() => expect(controller.attachment()).toBe(file));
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
    await waitFor(() => expect(controller.attachment()).toBe(empty));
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
    expect(controller.attachment()).toBeNull();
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
    await waitFor(() => expect(picked.controller.attachment()).toBe(pickedFile));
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
    await waitFor(() => expect(pasted.controller.attachment()).toBe(pastedFile));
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
