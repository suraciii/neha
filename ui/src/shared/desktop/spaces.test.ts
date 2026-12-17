import { afterEach, describe, expect, it, vi } from "vitest";
import {
  openLocalWorkspaceOnThisComputer,
  openSpaceFileInDesktop,
  resolveDroppedFolderPath,
  type SpacePageBridge,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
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
    await expect(openSpaceFileInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
    await expect(saveSpaceFileAsInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });

    installBridge(oldSpaceBridge());
    expect(spacePageBridge()).not.toBeNull();
    await expect(openLocalWorkspaceOnThisComputer()).resolves.toEqual({ ok: false });
    await expect(resolveDroppedFolderPath(notes())).resolves.toBeNull();
    await expect(openSpaceFileInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
    await expect(saveSpaceFileAsInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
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
    expect(openLocalWorkspace).not.toHaveBeenCalled();
  });

  it("forwards the calls to the Space shell and keeps its answer", async () => {
    const openLocalWorkspace = vi.fn(async () => ({ ok: true }));
    const resolve = vi.fn(async () => "/Users/ada/notes");
    const openSpaceFile = vi.fn(async () => ({ ok: true, revealed: true }));
    const saveSpaceFileAs = vi.fn(async () => ({ ok: false, canceled: true }));
    installBridge(
      oldSpaceBridge({
        openLocalWorkspace,
        resolveDroppedFolderPath: resolve,
        openSpaceFile,
        saveSpaceFileAs,
      }),
    );
    const file = notes();

    await expect(openLocalWorkspaceOnThisComputer()).resolves.toEqual({ ok: true });
    await expect(openLocalWorkspaceOnThisComputer("Scout")).resolves.toEqual({ ok: true });
    expect(openLocalWorkspace).toHaveBeenNthCalledWith(1);
    expect(openLocalWorkspace).toHaveBeenNthCalledWith(2, "Scout");

    await expect(resolveDroppedFolderPath(file)).resolves.toBe("/Users/ada/notes");
    expect(resolve).toHaveBeenCalledWith(file);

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
        openSpaceFile: broken(null) as SpacePageBridge["openSpaceFile"],
        saveSpaceFileAs: broken("no") as SpacePageBridge["saveSpaceFileAs"],
      }),
    );
    await expect(openLocalWorkspaceOnThisComputer()).resolves.toEqual({ ok: false });
    await expect(resolveDroppedFolderPath(notes())).resolves.toBeNull();
    await expect(openSpaceFileInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
    await expect(saveSpaceFileAsInDesktop("f1", "notes.txt")).resolves.toEqual({ ok: false });
  });
});
