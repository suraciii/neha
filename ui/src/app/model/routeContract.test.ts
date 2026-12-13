// The Android shell and the client share one `history.state` contract: the
// shell's ROOT_STATE_JS decides whether the system Back exits the app or steps
// back inside it by reading the entry route.ts writes. This test runs the
// shell's own script against entries the real client writes, so a field rename
// or a surface that stops writing itself fails here instead of on a phone.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";

import { space } from "@/test/fakeSpace";
import { element, mobile, openSettingsSurface, renderApp, rosterRow, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const MAIN_ACTIVITY = resolve(
  process.cwd(),
  "..",
  "apps/android/android/app/src/main/java/ai/neha/android/MainActivity.java",
);

// The shell's script as the Java source spells it: the constant is a run of
// adjacent string literals, so joining them reproduces the JavaScript exactly.
function rootStateScript(): string {
  const source = readFileSync(MAIN_ACTIVITY, "utf8");
  const field = source.match(/ROOT_STATE_JS =\s*([\s\S]*?);\n/);
  const body = field?.[1];
  if (!body) throw new Error("MainActivity.java no longer declares ROOT_STATE_JS");
  const literals = [...body.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map(
    (match) => JSON.parse(`"${match[1]}"`) as string,
  );
  return literals.join("");
}

function androidSaysRoot(): boolean {
  // The script is an IIFE expression; `new Function` needs the return to hand
  // its value back.
  return Boolean(new Function(`return ${rootStateScript()}`)());
}

describe("the Android root-state contract", () => {
  useView();

  it("treats the Chat list as the root screen", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());

    // The list of Chats is the screen the shell shows at the root: Android Back
    // leaves the app here.
    expect(androidSaysRoot()).toBe(true);
  });

  it("treats an open Chat as a step inside the app", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());

    fireEvent.click(rosterRow(view, "Scout"));
    await waitFor(() => expect(element(view, ".app--detail")).toBeTruthy());
    expect(history.state?.chat).toBe(space.chat.id);
    // The entry names the Chat, so Back returns to the list instead of leaving.
    expect(androidSaysRoot()).toBe(false);

    fireEvent.click(await waitFor(() => element(view, ".chat__name")));
    await waitFor(() => expect(history.state?.view).toBe("bot-overview"));
    expect(androidSaysRoot()).toBe(false);
    fireEvent.click(element(view, ".computer__settings"));
    await waitFor(() => expect(history.state?.view).toBe("bots"));
    expect(androidSaysRoot()).toBe(false);
  });

  it("treats an open Board as a step inside the app", async () => {
    history.replaceState(null, "");
    mobile();
    space.boards = [
      {
        board: "board1",
        owner: space.account.id,
        name: "Launch Board",
        claimants: [],
        tags: [],
        created: "2026-01-01T00:00:00.000Z",
        standalone: true,
        members: [],
        archived: false,
      },
    ];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());

    fireEvent.click(rosterRow(view, "Launch Board"));
    await waitFor(() => expect(element(view, ".board-view")).toBeTruthy());
    // The entry names the Board, so Android Back returns to the Boards list.
    expect(history.state?.view).toBe("board");
    expect(history.state?.board).toBe("board1");
    expect(androidSaysRoot()).toBe(false);
  });

  it("treats an open Settings surface as a step inside the app", async () => {
    history.replaceState(null, "");
    mobile();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());

    await openSettingsSurface(view);
    expect(history.state?.settings).toBe(true);
    // A surface over the root is still a step: Back closes it.
    expect(androidSaysRoot()).toBe(false);
  });
});
