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

  it("opens a Settings deep link as the root under the dialog", async () => {
    history.replaceState(null, "", "/settings/general");
    mobile();
    const before = history.length;
    const view = renderApp();

    // The Console card's link lands on the dialog with the Space root beneath
    // it: one step pushed over the entry the page loaded.
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    expect(history.length).toBe(before + 1);
    expect(location.pathname).toBe("/settings/general");
    expect(history.state?.settings).toBe(true);
    expect(history.state?.section).toBe("general");
    // Entering Settings is a step inside the app, not the root.
    expect(androidSaysRoot()).toBe(false);

    // The system Back returns to the root the dialog was opened over, and the
    // address bar names it.
    history.back();
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(location.pathname).toBe("/");
    expect(history.state?.chat).toBeNull();
    expect(history.state?.view).toBe("chats");
    expect(history.state?.settings).toBe(false);
    expect(history.state?.section).toBeNull();
    expect(androidSaysRoot()).toBe(true);
  });

  it("falls back to General for a Settings section this build does not know", async () => {
    history.replaceState(null, "", "/settings/not-a-section");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    expect(location.pathname).toBe("/settings/general");
    expect(history.state?.section).toBe("general");
  });

  it("leaves the root address when Settings closes on a wide window", async () => {
    history.replaceState(null, "", "/settings/general");
    const view = renderApp();
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    expect(location.pathname).toBe("/settings/general");

    fireEvent.click(element(view, ".settings .dialog__close"));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(location.pathname).toBe("/");
  });

  it("returns a Local Space's old Console address to the Space root", async () => {
    history.replaceState(null, "", "/account");
    const view = renderApp({
      deployment: {
        deployment_mode: "local",
        address_mode: "single_origin",
        ux_mode: "single",
        default_space_id: "s1",
        root_origin: window.location.origin,
      },
    });

    // A Local Space renders no Console, so the shell puts the reader back on
    // the Space root instead of a page that never shows there.
    await waitFor(() => expect(location.pathname).toBe("/"));
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
  });
});
