// The Screen workbench's file list: the Chat's File index as FileCard rows,
// ordered by name, with an honest empty state.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import type { FileSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ComputerFiles from "./ComputerFiles";

function file(id: string, name: string, size = 1024, mediaType = "text/plain"): FileSummary {
  return {
    id,
    chat: "h1",
    name,
    media_type: mediaType,
    size,
    sha256: "ab".repeat(32),
    author: { kind: "user", id: "u1" },
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
  };
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("ComputerFiles", () => {
  it("lists a Chat's Files by name through the shared File row", () => {
    const view = render(() => (
      <ComputerFiles
        files={{
          two: file("two", "zeta.txt", 2048),
          one: file("one", "alpha.txt", 512),
        }}
      />
    ));
    const names = [...view.container.querySelectorAll(".file-card__name")].map(
      (node) => node.textContent,
    );
    expect(names).toEqual(["alpha.txt", "zeta.txt"]);
    expect(view.container.querySelectorAll(".file-card").length).toBe(2);
    // The list names the Chat's own files honestly, not the Computer Workspace.
    expect(view.container.querySelector(".computer-files__title")?.textContent).toBe("Chat files");
    expect(view.container.querySelector(".computer-files__hint")?.textContent).toBe(
      "Files shared in this chat.",
    );
    expect(view.container.querySelector('a[download="alpha.txt"]')?.getAttribute("href")).toBe(
      "/api/files/one",
    );
    expect(view.container.textContent).toContain("512 B");
  });

  it("keeps a missing summary usable and shows the empty state for no Files", () => {
    const view = render(() => (
      <ComputerFiles files={{ loose: undefined as unknown as FileSummary }} />
    ));
    expect(view.container.querySelector(".file-card__name")?.textContent).toBe("loose");
    expect(view.container.querySelector('a[download="loose"]')?.getAttribute("href")).toBe(
      "/api/files/loose",
    );
    view.unmount();

    const empty = render(() => <ComputerFiles files={{}} />);
    expect(empty.container.querySelector(".file-card")).toBeNull();
    expect(empty.container.querySelector(".computer-files__empty")?.textContent).toBe(
      "No files in this chat yet.",
    );
    empty.unmount();

    const missing = render(() => <ComputerFiles />);
    expect(missing.container.querySelector(".computer-files__empty")?.textContent).toBe(
      "No files in this chat yet.",
    );
  });

  it("steps through the visible image rows in one lightbox", async () => {
    const view = render(() => (
      <ComputerFiles
        files={{
          two: file("two", "b.png", 2048, "image/png"),
          one: file("one", "a.png", 1024, "image/png"),
        }}
      />
    ));
    const preview = view.getByRole("button", { name: "View image a.png" });
    fireEvent.click(preview!, { detail: 1 });
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(within(dialog).getByText("1 of 2")).toBeTruthy();
    flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));
    expect(dialog.querySelector("img")?.getAttribute("src")).toBe("/api/files/two?inline=1");
    fireEvent.click(screen.getByRole("button", { name: "Close image" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });
});
