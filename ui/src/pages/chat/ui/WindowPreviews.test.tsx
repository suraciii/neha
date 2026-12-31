import { fireEvent, waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import type { WindowPreviewView } from "@/shared/api";
import { emitWindowPreviewsChanged, FakeCommands, space } from "@/test/fakeSpace";
import { element, openChat, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function preview(overrides: Partial<WindowPreviewView> = {}): WindowPreviewView {
  return {
    id: "w1",
    app_name: "Notes",
    window_title: "Inbox",
    state: "observing",
    updated_at: "2026-01-01T00:00:00.000Z",
    ...overrides,
  };
}

describe("window previews in the Chat surface", () => {
  it("maps run_show metadata, applies live replacement frames, and opens the stable lightbox", async () => {
    space.statuses.h1 = "working";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = { status: "running", steps: [{ index: 1, tool_calls: 1 }] };
    space.windowPreviews.r1 = [preview()];
    const restored = await new FakeCommands().command("run_show", { run: "r1" });
    expect(restored.window_previews?.[0]?.app_name).toBe("Notes");
    space.runShows.length = 0;
    const view = await openChat();
    await waitFor(() => expect(space.runShows).toContain("r1"));
    await waitFor(() => expect(view.container.querySelector("[data-run]")).toBeTruthy());
    expect(FakeCommands.current?.onWindowPreviewsChanged).toBeTypeOf("function");
    emitWindowPreviewsChanged("r1", [preview()]);
    await waitFor(() =>
      expect(document.querySelector("[data-window-preview] img")?.getAttribute("src")).toBe(
        "/api/runs/r1/window-previews/w1?v=2026-01-01T00%3A00%3A00.000Z",
      ),
    );

    emitWindowPreviewsChanged("r1", [
      preview({
        id: "w2",
        app_name: "Safari",
        window_title: "Docs",
        state: "acted",
        updated_at: "2026-01-01T00:00:05.000Z",
      }),
    ]);
    await waitFor(() =>
      expect(document.querySelector("[data-window-preview] img")?.getAttribute("src")).toBe(
        "/api/runs/r1/window-previews/w2?v=2026-01-01T00%3A00%3A05.000Z",
      ),
    );
    expect(document.querySelector("[data-window-preview] span")?.textContent).toBe("Safari · Docs");

    fireEvent.click(element(view, "[data-window-preview]"));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    expect(document.querySelector('[role="dialog"] img')?.getAttribute("src")).toBe(
      "/api/runs/r1/window-previews/w2?v=2026-01-01T00%3A00%3A05.000Z",
    );

    // An updated frame for the same open preview refreshes the lightbox image URL.
    emitWindowPreviewsChanged("r1", [
      preview({
        id: "w2",
        app_name: "Safari",
        window_title: "Docs (updated)",
        state: "acted",
        updated_at: "2026-01-01T00:00:09.000Z",
      }),
    ]);
    await waitFor(() =>
      expect(document.querySelector('[role="dialog"] img')?.getAttribute("src")).toBe(
        "/api/runs/r1/window-previews/w2?v=2026-01-01T00%3A00%3A09.000Z",
      ),
    );

    emitWindowPreviewsChanged("r1", []);
    await waitFor(() =>
      expect(document.querySelector('section[aria-label="Window previews"]')).toBeNull(),
    );
    expect(document.querySelector('[role="dialog"]')).toBeTruthy();
  });
});
