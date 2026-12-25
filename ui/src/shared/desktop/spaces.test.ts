import { afterEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_SPACE_EXPORT_FILE_NAME,
  localSpacePage,
  openLocalWorkspaceOnThisComputer,
  openSpaceFileInDesktop,
  resolveDroppedFilePath,
  resolveDroppedFolderPath,
  type SpacePageBridge,
  saveChatExportAsInDesktop,
  saveSpaceExportAsInDesktop,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
  validSpaceUrl,
} from "./spaces";

function installBridge(value: unknown) {
  Object.defineProperty(window, "nehaDesktop", {
    configurable: true,
    writable: true,
    value,
  });
}

// The least a Space page's shell answers: enough for `spacePageBridge` to
// recognize the page kind. A shell from before the workspace and file actions
// has only these.
function oldSpaceBridge(overrides: Partial<SpacePageBridge> = {}): SpacePageBridge {
  return {
    openSpaces: () => {},
    getSpaceLabel: async () => "Acme",
    hostedRoot: async () => null,
    openYourSpaces: async () => ({ ok: true }),
    onSpaceAttention: () => () => {},
    ...overrides,
  };
}

const notes = () => new File(["notes"], "notes.txt");

afterEach(() => {
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("desktop space bridge workspace and file actions", () => {
  it("answers a browser and an older shell without the actions", async () => {
    await expect(openLocalWorkspaceOnThisComputer()).resolves.toEqual({ ok: false });
    await expect(resolveDroppedFolderPath(notes())).resolves.toBeNull();
    await expect(resolveDroppedFilePath(notes())).resolves.toBeNull();
    await expect(openSpaceFileInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
    await expect(saveSpaceFileAsInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
    await expect(saveSpaceExportAsInDesktop()).resolves.toEqual({ ok: false });
    await expect(saveChatExportAsInDesktop("chat-1", "chat.md")).resolves.toEqual({ ok: false });

    installBridge(oldSpaceBridge());
    expect(spacePageBridge()).not.toBeNull();
    await expect(openLocalWorkspaceOnThisComputer()).resolves.toEqual({ ok: false });
    await expect(resolveDroppedFolderPath(notes())).resolves.toBeNull();
    await expect(resolveDroppedFilePath(notes())).resolves.toBeNull();
    await expect(openSpaceFileInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
    await expect(saveSpaceFileAsInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
    await expect(saveSpaceExportAsInDesktop()).resolves.toEqual({ ok: false });
    await expect(saveChatExportAsInDesktop("chat-1", "chat.md")).resolves.toEqual({ ok: false });
  });

  it("never reaches a launcher page's bridge", async () => {
    const openLocalWorkspace = vi.fn(async () => ({ ok: true }));
    installBridge({
      chooseLocal: async () => ({ ok: true }),
      connectRemote: async () => ({ ok: true }),
      platform: "darwin",
      openLocalWorkspace,
    });
    expect(spacePageBridge()).toBeNull();
    await expect(openLocalWorkspaceOnThisComputer()).resolves.toEqual({ ok: false });
    await expect(openSpaceFileInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
    await expect(saveSpaceExportAsInDesktop()).resolves.toEqual({ ok: false });
    expect(openLocalWorkspace).not.toHaveBeenCalled();
  });

  it("forwards the calls to the Space shell and keeps its answer", async () => {
    const openLocalWorkspace = vi.fn(async () => ({ ok: true }));
    const resolve = vi.fn(async () => "/Users/ada/notes");
    const resolveFile = vi.fn(async () => "/Users/ada/large.mp3");
    const openSpaceFile = vi.fn(async () => ({ ok: true, revealed: true }));
    const saveSpaceFileAs = vi.fn(async () => ({ ok: false, canceled: true }));
    const saveSpaceExportAs = vi.fn(async () => ({
      ok: true,
      path: "/Users/ada/neha-space-export.tar.gz",
    }));
    const saveChatExportAs = vi.fn(async () => ({
      ok: true,
      path: "/Users/ada/chat.md",
    }));
    installBridge(
      oldSpaceBridge({
        openLocalWorkspace,
        resolveDroppedFolderPath: resolve,
        resolveDroppedFilePath: resolveFile,
        openSpaceFile,
        saveSpaceFileAs,
        saveSpaceExportAs,
        saveChatExportAs,
      }),
    );
    const file = notes();

    await expect(openLocalWorkspaceOnThisComputer()).resolves.toEqual({ ok: true });
    await expect(openLocalWorkspaceOnThisComputer("Scout")).resolves.toEqual({ ok: true });
    expect(openLocalWorkspace).toHaveBeenNthCalledWith(1);
    expect(openLocalWorkspace).toHaveBeenNthCalledWith(2, "Scout");

    await expect(resolveDroppedFolderPath(file)).resolves.toBe("/Users/ada/notes");
    expect(resolve).toHaveBeenCalledWith(file);
    await expect(resolveDroppedFilePath(file)).resolves.toBe("/Users/ada/large.mp3");
    expect(resolveFile).toHaveBeenCalledWith(file);

    await expect(openSpaceFileInDesktop("f1", "notes.txt")).resolves.toEqual({
      ok: true,
      revealed: true,
    });
    expect(openSpaceFile).toHaveBeenCalledWith("f1", "notes.txt");

    await expect(saveSpaceFileAsInDesktop("f1", "notes.txt")).resolves.toEqual({
      ok: false,
      canceled: true,
    });
    expect(saveSpaceFileAs).toHaveBeenCalledWith("f1", "notes.txt");

    await expect(saveSpaceExportAsInDesktop()).resolves.toEqual({
      ok: true,
      path: "/Users/ada/neha-space-export.tar.gz",
    });
    expect(saveSpaceExportAs).toHaveBeenNthCalledWith(1, DEFAULT_SPACE_EXPORT_FILE_NAME);
    await expect(saveSpaceExportAsInDesktop("team.tar.gz")).resolves.toEqual({
      ok: true,
      path: "/Users/ada/neha-space-export.tar.gz",
    });
    expect(saveSpaceExportAs).toHaveBeenNthCalledWith(2, "team.tar.gz");

    await expect(saveChatExportAsInDesktop("chat-1", "chat.md")).resolves.toEqual({
      ok: true,
      path: "/Users/ada/chat.md",
    });
    expect(saveChatExportAs).toHaveBeenCalledWith("chat-1", "chat.md");
  });

  it("keeps a shell refusal and contains a broken call", async () => {
    installBridge(
      oldSpaceBridge({
        openLocalWorkspace: async () => ({ ok: false, error: "drive E: is not connected" }),
        resolveDroppedFolderPath: async () => {
          throw new Error("ipc down");
        },
        openSpaceFile: async () => {
          throw new Error("ipc down");
        },
        saveSpaceFileAs: async () => ({ ok: false, canceled: true }),
      }),
    );

    await expect(openLocalWorkspaceOnThisComputer()).resolves.toEqual({
      ok: false,
      error: "drive E: is not connected",
    });
    await expect(resolveDroppedFolderPath(notes())).resolves.toBeNull();
    await expect(openSpaceFileInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
    await expect(saveSpaceFileAsInDesktop("f1", "notes.txt")).resolves.toEqual({
      ok: false,
      canceled: true,
    });
  });

  it("treats a malformed shell answer as unavailable", async () => {
    const broken = (value: unknown) => (async () => value) as unknown as () => Promise<never>;
    installBridge(
      oldSpaceBridge({
        openLocalWorkspace: broken(undefined) as SpacePageBridge["openLocalWorkspace"],
        resolveDroppedFolderPath: broken(42) as SpacePageBridge["resolveDroppedFolderPath"],
        resolveDroppedFilePath: broken(42) as SpacePageBridge["resolveDroppedFilePath"],
        openSpaceFile: broken(null) as SpacePageBridge["openSpaceFile"],
        saveSpaceFileAs: broken("no") as SpacePageBridge["saveSpaceFileAs"],
        saveSpaceExportAs: broken(42) as SpacePageBridge["saveSpaceExportAs"],
        saveChatExportAs: broken(42) as SpacePageBridge["saveChatExportAs"],
      }),
    );
    await expect(openLocalWorkspaceOnThisComputer()).resolves.toEqual({ ok: false });
    await expect(resolveDroppedFolderPath(notes())).resolves.toBeNull();
    await expect(resolveDroppedFilePath(notes())).resolves.toBeNull();
    await expect(openSpaceFileInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
    await expect(saveSpaceFileAsInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
    await expect(saveSpaceExportAsInDesktop()).resolves.toEqual({ ok: false });
    await expect(saveChatExportAsInDesktop("chat-1", "chat.md")).resolves.toEqual({ ok: false });
  });

  it("keeps an export path, cancellation, refusal, and a broken call distinct", async () => {
    const saveSpaceExportAs = vi
      .fn()
      .mockResolvedValueOnce({ ok: true, path: "/Users/ada/out.tar.gz" })
      .mockResolvedValueOnce({ ok: true, canceled: true })
      .mockResolvedValueOnce({ ok: false, error: "The Space data could not be exported." })
      .mockRejectedValueOnce(new Error("ipc down"));
    installBridge(oldSpaceBridge({ saveSpaceExportAs }));

    await expect(saveSpaceExportAsInDesktop()).resolves.toEqual({
      ok: true,
      path: "/Users/ada/out.tar.gz",
    });
    await expect(saveSpaceExportAsInDesktop()).resolves.toEqual({ ok: true, canceled: true });
    await expect(saveSpaceExportAsInDesktop()).resolves.toEqual({
      ok: false,
      error: "The Space data could not be exported.",
    });
    await expect(saveSpaceExportAsInDesktop()).resolves.toEqual({ ok: false });
  });

  it("reports localSpacePage only from the explicit Space bridge flag", () => {
    expect(localSpacePage()).toBe(false);

    installBridge(oldSpaceBridge());
    expect(localSpacePage()).toBe(false);

    installBridge(oldSpaceBridge({ isLocalSpace: false }));
    expect(localSpacePage()).toBe(false);

    installBridge(oldSpaceBridge({ isLocalSpace: true }));
    expect(localSpacePage()).toBe(true);

    installBridge({
      chooseLocal: async () => ({ ok: true }),
      connectRemote: async () => ({ ok: true }),
      platform: "darwin",
      isLocalSpace: true,
    });
    expect(localSpacePage()).toBe(false);
  });
});

describe("validSpaceUrl", () => {
  const code = "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QE";

  it("accepts Space addresses, direct connect codes, and links carrying #p2p=", () => {
    expect(validSpaceUrl("https://space.example.com")).toBe(true);
    expect(validSpaceUrl("http://neha-abc.localhost:7337/")).toBe(true);
    expect(validSpaceUrl(` ${code} `)).toBe(true);
    expect(validSpaceUrl(`https://space.example.com/#p2p=${encodeURIComponent(code)}`)).toBe(true);
    expect(
      validSpaceUrl(`https://space.example.com/page?x=1#other=1&p2p=${encodeURIComponent(code)}`),
    ).toBe(true);
  });

  it("refuses a malformed connect code and a link whose #p2p= holds no code", () => {
    expect(validSpaceUrl("neha-connect/1:")).toBe(false);
    expect(validSpaceUrl("neha-connect/1:not valid")).toBe(false);
    expect(validSpaceUrl("https://space.example.com/#p2p=")).toBe(false);
    expect(validSpaceUrl("https://space.example.com/#p2p=neha-connect%2F1%3A")).toBe(false);
    expect(validSpaceUrl("https://space.example.com/#p2p=other")).toBe(false);
    expect(validSpaceUrl("https://user:secret@space.example.com/#p2p=" + code)).toBe(false);
    expect(validSpaceUrl("ftp://space.example.com/#p2p=" + encodeURIComponent(code))).toBe(false);
    expect(validSpaceUrl("")).toBe(false);
    expect(validSpaceUrl("not an address")).toBe(false);
  });
});
