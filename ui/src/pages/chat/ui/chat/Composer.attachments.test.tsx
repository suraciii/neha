import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot, Commands, Group, MessageRoute, SendOutcome, User } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import Composer from "./Composer";
import { chatPortsFromFlat } from "./chatPorts.testkit";
import { ChatViewProvider } from "./context";
import { createChatIdentity } from "./identity";
import { createChatStatus } from "./status";
import { type ComposerController, createComposer } from "./useComposer";

const account = {
  id: "u1",
  display_name: "Ada",
  is_admin: false,
  role: "member",
} as unknown as Account;

const bot = {
  id: "b1",
  owner: "u1",
  name: "Sage",
  computer: "p1",
  chat: "h1",
  created: "2026-01-01T00:00:00.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: {},
  skills: [],
  mcps: [],
} as unknown as Bot;

type SendHandler = (
  text: string,
  files: File[],
  route?: MessageRoute,
  mode?: import("@/shared/api").InFlightMode,
  onSent?: (message: string) => void,
  options?: import("@/shared/api").SendOptions,
) => Promise<SendOutcome>;

interface Mounted {
  controller: ComposerController;
  view: ReturnType<typeof render>;
  draft: () => string;
  setDraft: (text: string) => void;
}

function mountComposer(
  options: {
    draft?: string;
    error?: string | null;
    group?: Group | null;
    onSend?: SendHandler;
  } = {},
): Mounted {
  const [draft, setDraft] = createSignal(options.draft ?? "");
  const [edits, setEdits] = createSignal(0);
  let controller!: ComposerController;
  const view = render(() => {
    const viewProps = {
      account,
      bot,
      bots: [bot],
      conversationId: options.group?.id,
      chat: null,
      group: options.group ?? (null as Group | null),
      users: [] as User[],
      models: [],
      providers: [],
      vendors: [],
      groups: options.group ? [options.group] : [],
      submitting: false,
      get draft() {
        return draft();
      },
      get edits() {
        return edits();
      },
      mobile: false,
      busy: false,
      canStop: false,
      inFlightMode: "steer" as const,
      error: options.error ?? null,
      onDraft: (text: string) => setDraft(text),
      onEdit: (text: string) => {
        setDraft(text);
        setEdits((value) => value + 1);
      },
      onSend: (
        text: string,
        files: File[],
        route?: MessageRoute,
        mode?: import("@/shared/api").InFlightMode,
        onSent?: (message: string) => void,
        sendOptions?: import("@/shared/api").SendOptions,
      ) =>
        options.onSend
          ? options.onSend(text, files, route, mode, onSent, sendOptions)
          : Promise.resolve("sent" as SendOutcome),
      commands: { command: vi.fn() } as unknown as Commands,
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
        <Composer identity={identity} status={status} composer={controller} submitting={false} />
      </ChatViewProvider>
    );
  });
  return { controller, view, draft, setDraft };
}

function pickFiles(view: Mounted, files: File[]) {
  const picker = view.view.container.querySelector<HTMLInputElement>('input[type="file"]');
  if (!picker) throw new Error("no file picker");
  flush(() => fireEvent.change(picker, { target: { files } }));
}

function formOf(view: Mounted): HTMLFormElement {
  const form = view.view.container.querySelector("form");
  if (!form) throw new Error("no composer form");
  return form;
}

function railOf(view: Mounted): HTMLElement | null {
  return view.view.queryByRole("list", { name: t("chat.attachments.label") });
}

function textbox(view: Mounted): HTMLTextAreaElement {
  return view.view.getByRole<HTMLTextAreaElement>("textbox");
}

function attachments(view: Mounted): HTMLElement[] {
  return [...view.view.container.querySelectorAll<HTMLElement>("[data-attachment-id]")];
}

let blobSerial = 0;
let originalCreate: PropertyDescriptor | undefined;
let originalRevoke: PropertyDescriptor | undefined;

beforeEach(() => {
  setLocale("en-US");
  blobSerial = 0;
  originalCreate = Object.getOwnPropertyDescriptor(URL, "createObjectURL");
  originalRevoke = Object.getOwnPropertyDescriptor(URL, "revokeObjectURL");
  Object.defineProperty(URL, "createObjectURL", {
    configurable: true,
    value: vi.fn(() => `blob:attachment-${++blobSerial}`),
  });
  Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: vi.fn() });
});

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  if (originalCreate) Object.defineProperty(URL, "createObjectURL", originalCreate);
  else Reflect.deleteProperty(URL, "createObjectURL");
  if (originalRevoke) Object.defineProperty(URL, "revokeObjectURL", originalRevoke);
  else Reflect.deleteProperty(URL, "revokeObjectURL");
});

function png(name: string): File {
  return new File(["image"], name, { type: "image/png" });
}

function pdf(name: string): File {
  return new File(["pdf"], name, { type: "application/pdf" });
}

describe("Composer attachment rail", () => {
  it("mounts only when a draft has attachments, inside the pill, with full-name labels", () => {
    const mounted = mountComposer();
    expect(railOf(mounted)).toBeNull();
    expect(formOf(mounted).classList.contains("composer--has-attachments")).toBe(false);

    pickFiles(mounted, [png("photo.png"), pdf("notes.pdf")]);
    const form = formOf(mounted);
    const pill = form.querySelector<HTMLElement>("[data-drop]")!;
    const rail = railOf(mounted)!;
    const field = textbox(mounted);
    expect(form.classList.contains("composer--has-attachments")).toBe(true);
    expect(pill.contains(rail)).toBe(true);
    expect(rail.compareDocumentPosition(field) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    const cards = attachments(mounted);
    expect(cards).toHaveLength(2);
    expect(cards[0]?.classList.contains("attachment--image")).toBe(true);
    expect(cards[1]?.classList.contains("attachment--file")).toBe(true);
    expect(cards[0]?.querySelector("img")?.getAttribute("src")).toBe("blob:attachment-1");
    const imageButton = within(cards[0]!).getByRole<HTMLButtonElement>("button", {
      name: /Preview image photo\.png/,
    });
    expect(imageButton.getAttribute("aria-label")).toBe("Preview image photo.png · 5 B");
    const fileButton = within(cards[1]!).getByRole<HTMLButtonElement>("button", {
      name: "notes.pdf, 3 B",
    });
    expect(fileButton.getAttribute("aria-label")).toBe("notes.pdf, 3 B");
    expect(cards[1]?.textContent).toContain("notes.pdf");
    expect(
      within(cards[1]!).getByRole("button", {
        name: t("chat.attachment.remove", { name: "notes.pdf" }),
      }),
    ).toBeTruthy();

    flush(() => fireEvent.click(fileButton));
    const noticeClose = mounted.view.getByRole("button", { name: "Close" });
    expect(noticeClose.parentElement?.textContent).toContain("notes.pdf");
    expect(fileButton.getAttribute("aria-expanded")).toBe("true");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("keeps the composed Group composer order with text and attachments", () => {
    const group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
      status: "idle",
      active_runs: [],
    } as unknown as Group;
    const mounted = mountComposer({ draft: "Group draft", group });
    pickFiles(mounted, [png("photo.png"), pdf("notes.pdf")]);
    const form = formOf(mounted);
    expect(form.classList.contains("composer--group")).toBe(true);
    expect(form.classList.contains("composer--composed")).toBe(true);
    expect(form.classList.contains("composer--has-attachments")).toBe(true);
    const pill = form.querySelector<HTMLElement>("[data-drop]")!;
    const rail = railOf(mounted)!;
    const field = mounted.view.getByRole<HTMLTextAreaElement>("combobox");
    expect(pill.contains(rail)).toBe(true);
    expect(rail.compareDocumentPosition(field) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(attachments(mounted)).toHaveLength(2);
  });

  it("falls back to a file chip for unsafe raster formats and broken previews without changing the file", () => {
    const mounted = mountComposer();
    const heic = new File(["heic"], "camera.heic", { type: "image/heic" });
    pickFiles(mounted, [heic, png("broken.png")]);
    const cards = attachments(mounted);
    expect(cards).toHaveLength(2);
    expect(cards[0]?.classList.contains("attachment--file")).toBe(true);
    expect(cards[0]?.querySelector("img")).toBeNull();
    expect(cards[0]?.querySelector("use")?.getAttribute("href")).toContain("#i-image");
    const heicId = cards[0]?.dataset.attachmentId ?? "";
    expect(mounted.controller.brokenPreviewIds().has(heicId)).toBe(true);
    expect(mounted.controller.attachments().map((entry) => entry.file.name)).toEqual([
      "camera.heic",
      "broken.png",
    ]);

    const preview = cards[1]?.querySelector("img");
    if (!preview) throw new Error("missing image preview");
    flush(() => fireEvent.error(preview));
    const updated = attachments(mounted);
    expect(updated[1]?.classList.contains("attachment--file")).toBe(true);
    expect(updated[1]?.querySelector("img")).toBeNull();
    expect(updated[1]?.querySelector("use")?.getAttribute("href")).toContain("#i-image");
    const brokenId = updated[1]?.dataset.attachmentId ?? "";
    expect(mounted.controller.brokenPreviewIds().has(brokenId)).toBe(true);

    const chip = within(updated[1]!).getByRole<HTMLButtonElement>("button", {
      name: "broken.png, 5 B",
    });
    flush(() => fireEvent.click(chip));
    expect(
      mounted.view.getByRole("button", { name: "Close" }).parentElement?.textContent,
    ).toContain("broken.png");
    expect(screen.queryByRole("dialog")).toBeNull();
  });

  it("opens the draft lightbox, removes the current picture, selects its neighbor, and closes to the input", async () => {
    const mounted = mountComposer();
    pickFiles(mounted, [png("one.png"), png("two.png"), png("three.png")]);
    const cards = attachments(mounted);
    const second = within(cards[1]!).getByRole<HTMLButtonElement>("button", {
      name: /Preview image two\.png/,
    });
    flush(() => fireEvent.click(second, { detail: 1 }));
    let dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(within(dialog).getByText("2 of 3")).toBeTruthy();
    expect(within(dialog).queryByRole("link")).toBeNull();
    const remove = () => within(dialog).getByRole<HTMLButtonElement>("button", { name: "Remove" });

    flush(() => fireEvent.click(remove()));
    await waitFor(() =>
      expect(within(screen.getByRole("dialog")).getByRole("heading").textContent).toBe("three.png"),
    );
    dialog = screen.getByRole("dialog");
    expect(within(dialog).getByText("2 of 2")).toBeTruthy();

    flush(() => fireEvent.click(remove()));
    await waitFor(() =>
      expect(within(screen.getByRole("dialog")).getByRole("heading").textContent).toBe("one.png"),
    );
    dialog = screen.getByRole("dialog");
    expect(within(dialog).queryByText(/^\d+ of \d+$/)).toBeNull();

    flush(() => fireEvent.click(remove()));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(mounted.controller.attachments()).toEqual([]);
    await waitFor(() => expect(document.activeElement).toBe(textbox(mounted)));
  });

  it("closes the draft lightbox to the input when only a file chip remains and returns focus on Escape", async () => {
    const mounted = mountComposer();
    pickFiles(mounted, [png("photo.png"), pdf("notes.pdf")]);
    const imageButton = within(attachments(mounted)[0]!).getByRole<HTMLButtonElement>("button", {
      name: /Preview image photo\.png/,
    });
    flush(() => fireEvent.click(imageButton, { detail: 1 }));
    await waitFor(() => expect(screen.getByRole("dialog")).toBeTruthy());
    flush(() =>
      fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Remove" })),
    );
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(attachments(mounted)).toHaveLength(1);
    expect(attachments(mounted)[0]?.classList.contains("attachment--file")).toBe(true);
    await waitFor(() => expect(document.activeElement).toBe(textbox(mounted)));

    // Keyboard close returns to the trigger; pointer close suppresses the ring.
    pickFiles(mounted, [png("second.png")]);
    const trigger = within(attachments(mounted)[1]!).getByRole<HTMLButtonElement>("button", {
      name: /Preview image second\.png/,
    });
    flush(() => fireEvent.click(trigger, { detail: 1 }));
    await waitFor(() => expect(screen.getByRole("dialog")).toBeTruthy());
    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    expect(trigger.hasAttribute("data-pointer-return")).toBe(true);
    flush(() => trigger.blur());
    expect(trigger.hasAttribute("data-pointer-return")).toBe(false);
  });

  it("keeps the upload snapshot locked before 300ms, shows progress after, and restores on cancel", async () => {
    vi.useFakeTimers();
    try {
      let resolveSend!: (outcome: SendOutcome) => void;
      let capturedSignal: AbortSignal | undefined;
      let sendOptions: import("@/shared/api").SendOptions | undefined;
      const mounted = mountComposer({
        draft: "describe this",
        onSend: (_text, _files, _route, _mode, _onSent, options) => {
          sendOptions = options;
          capturedSignal = options?.signal;
          return new Promise<SendOutcome>((resolve) => {
            resolveSend = resolve;
          });
        },
      });
      pickFiles(mounted, [png("photo.png"), pdf("notes.pdf")]);
      const form = formOf(mounted);
      const input = textbox(mounted);
      flush(() => fireEvent.submit(form));

      expect(mounted.controller.uploading()).toBe(true);
      expect(
        mounted.view.getByRole<HTMLButtonElement>("button", { name: /Preview image photo/ })
          .disabled,
      ).toBe(true);
      expect(mounted.view.queryByRole("button", { name: /^Remove / })).toBeNull();
      expect(input.hasAttribute("readonly")).toBe(true);
      expect(mounted.view.queryByRole("progressbar")).toBeNull();
      expect(attachments(mounted)).toHaveLength(2);

      await vi.advanceTimersByTimeAsync(300);
      flush();
      expect(sendOptions?.onUploadProgress).toBeTypeOf("function");
      sendOptions?.onUploadProgress?.({
        index: 1,
        total: 2,
        name: "photo.png",
        percent: 40,
      });
      flush();
      const progress = mounted.view.getByRole("progressbar");
      expect(progress.getAttribute("aria-valuenow")).toBe("40");
      expect(progress.getAttribute("aria-label")).toBe("Uploading 1/2 · 40%");
      expect(mounted.view.getByText("Uploading 1/2 · 40%")).toBeTruthy();
      const cancel = mounted.view.getByRole<HTMLButtonElement>("button", { name: "Cancel" });
      expect(cancel.textContent).toBe("Cancel");

      flush(() => fireEvent.click(cancel));
      expect(capturedSignal?.aborted).toBe(true);
      resolveSend("failed");
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(mounted.controller.uploading()).toBe(false);
      expect(mounted.controller.attachments().map((entry) => entry.file.name)).toEqual([
        "photo.png",
        "notes.pdf",
      ]);
      expect(mounted.draft()).toBe("describe this");
      expect(
        mounted.view.getByRole<HTMLButtonElement>("button", { name: /Preview image photo/ })
          .disabled,
      ).toBe(false);
      expect(mounted.view.getByRole("button", { name: "Remove notes.pdf" })).toBeTruthy();
      expect(mounted.view.queryByRole("progressbar")).toBeNull();
      expect(mounted.view.queryByText("Uploading 1/2 · 40%")).toBeNull();
      expect(input.hasAttribute("readonly")).toBe(false);
    } finally {
      vi.useRealTimers();
    }
  });

  it("restores order and offers Retry and dismiss after an upload failure, and hands off on success", async () => {
    vi.useFakeTimers();
    try {
      let resolveFirst!: (outcome: SendOutcome) => void;
      let resolveSecond!: (outcome: SendOutcome) => void;
      let call = 0;
      const filesSeen: string[][] = [];
      const mounted = mountComposer({
        draft: "send these",
        error: t("error.upload"),
        onSend: (_text, files) => {
          filesSeen.push(files.map((file) => file.name));
          call += 1;
          return new Promise<SendOutcome>((resolve) => {
            if (call === 1) resolveFirst = resolve;
            else resolveSecond = resolve;
          });
        },
      });
      pickFiles(mounted, [png("photo.png"), pdf("notes.pdf")]);
      const form = formOf(mounted);
      flush(() => fireEvent.submit(form));
      resolveFirst("failed");
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(mounted.controller.uploading()).toBe(false);
      expect(mounted.draft()).toBe("send these");
      expect(attachments(mounted).map((card) => card.dataset.attachmentId)).toHaveLength(2);
      expect(mounted.controller.attachments().map((entry) => entry.file.name)).toEqual([
        "photo.png",
        "notes.pdf",
      ]);
      const alert = mounted.view.getByRole("alert");
      expect(alert.textContent).toContain("The file could not be uploaded. Try again.");
      const retry = mounted.view.getByRole<HTMLButtonElement>("button", { name: "Retry" });
      expect(mounted.view.getByRole("button", { name: "Dismiss notice" })).toBeTruthy();
      expect(retry.disabled).toBe(false);

      flush(() => fireEvent.click(retry));
      expect(filesSeen).toEqual([
        ["photo.png", "notes.pdf"],
        ["photo.png", "notes.pdf"],
      ]);
      resolveSecond("sent");
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(mounted.controller.uploading()).toBe(false);
      expect(railOf(mounted)).toBeNull();
      expect(formOf(mounted).classList.contains("composer--has-attachments")).toBe(false);
      expect(mounted.view.queryByRole("alert")).toBeNull();

      // A failure can be dismissed quietly while its files stay in the rail.
      const third = mountComposer({
        error: t("error.upload"),
        onSend: () => Promise.resolve("failed" as SendOutcome),
      });
      pickFiles(third, [pdf("again.pdf")]);
      flush(() => fireEvent.submit(formOf(third)));
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(third.view.getByRole("alert")).toBeTruthy();
      flush(() => fireEvent.click(third.view.getByRole("button", { name: "Dismiss notice" })));
      expect(third.view.queryByRole("alert")).toBeNull();
      expect(attachments(third)).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });
});
