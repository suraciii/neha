// The Screen workbench's file list: the Chat's File index as FileCard rows,
// ordered by name, with an honest empty state.
import { cleanup, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import type { FileSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ComputerFiles from "./ComputerFiles";

function file(id: string, name: string, size = 1024): FileSummary {
  return {
    id,
    chat: "h1",
    name,
    media_type: "text/plain",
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
});
