// The Android shell and the client share one `history.state` contract: the
// shell's ROOT_STATE_JS decides whether the system Back exits the app or steps
// back inside it by reading the entry route.ts writes. This test runs the
// shell's own script against entries the real client writes, so a field rename
// or a surface that stops writing itself fails here instead of on a phone.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { pushConsoleHistory, seedConsoleHistory } from "@/pages/console/model/consoleRoute";
import { clearFragment, clearOAuthError, clearOAuthPending } from "@/shared/authentication";
import { browserLocation } from "@/shared/lib/navigation";
import { space } from "@/test/fakeSpace";
import {
  button,
  element,
  mobile,
  openSettingsSurface,
  renderApp,
  rosterRow,
  useView,
} from "@/test/view";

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

// The Console's own script as the Java source spells it.
function consoleBackScript(): string {
  const source = readFileSync(MAIN_ACTIVITY, "utf8");
  const field = source.match(/CONSOLE_BACK_JS =\s*([\s\S]*?);\n/);
  const body = field?.[1];
  if (!body) throw new Error("MainActivity.java no longer declares CONSOLE_BACK_JS");
  const literals = [...body.matchAll(/"((?:[^"\\]|\\.)*)"/g)].map(
    (match) => JSON.parse(`"${match[1]}"`) as string,
  );
  return literals.join("");
}

// The script reads the browser's `window` and `history` globals. Function
// parameters shadow them only for this call, so the jsdom environment is never
// modified.
function consoleSaysCanBack(options: {
  navigation?: { canGoBack?: unknown };
  state: unknown;
  length?: number;
}): boolean {
  const windowObject = options.navigation === undefined ? {} : { navigation: options.navigation };
  const historyObject = { state: options.state, length: options.length ?? 1 };
  return new Function("window", "history", `return ${consoleBackScript()}`)(
    windowObject,
    historyObject,
  ) as boolean;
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
    fireEvent.click(await waitFor(() => element(view, ".computer__settings")));
    await waitFor(() => expect(history.state?.view).toBe("bots"));
    expect(androidSaysRoot()).toBe(false);
  });

  it("walks a Chat's Thread link back to the draft and then to the root", async () => {
    history.replaceState(null, "");
    mobile();
    space.groups = [
      {
        id: "g1",
        owner: space.account.id,
        name: "Launch",
        created: "2026-01-01T00:00:00.000Z",
        members: [
          { member: { kind: "user", id: space.account.id }, role: "manage" },
          {
            member: { kind: "bot", id: space.bot.id },
            added_by: space.account.id,
            role: "post",
            subscription: "mentions",
          },
        ],
        status: "idle",
        active_runs: [],
      } as never,
    ];
    space.groupMessages = [
      {
        id: "th1",
        chat: "g1",
        author: { kind: "user", id: space.account.id },
        acting: null,
        text: "Linked thread root",
        at: "2026-01-01T00:00:00.000Z",
        seq: "1",
        run: null,
        file: null,
      } as never,
    ];
    space.groupThreads = [
      {
        thread: {
          id: "th1",
          chat: "g1",
          author: { kind: "user", id: space.account.id },
          preview: "Linked thread root",
          created: "2026-01-01T00:00:00.000Z",
          created_seq: "1",
          reply_count: 0,
          latest: null,
          participants: [{ kind: "user", id: space.account.id }],
          last_activity: "2026-01-01T00:00:00.000Z",
          last_activity_seq: "1",
        },
        status: "idle",
      } as never,
    ];
    space.messages = [
      {
        id: "m-card",
        chat: space.chat.id,
        author: { kind: "bot", id: space.bot.id },
        acting: null,
        text: "",
        at: "2026-01-01T00:00:00.000Z",
        seq: "2",
        run: null,
        file: null,
        card: {
          kind: "task_ref",
          input: {
            task: "t-thread",
            group: "g1",
            thread: "th1",
            title: "Linked thread",
            state: "draft",
          },
        },
      } as never,
    ];
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Scout")).toBeTruthy());
    fireEvent.click(rosterRow(view, "Scout"));
    const composer = await waitFor(() => {
      const found = view.container.querySelector<HTMLTextAreaElement>("textarea");
      if (!found) throw new Error("no composer");
      return found;
    });
    flush(() => fireEvent.input(composer, { target: { value: "keep this draft" } }));
    await waitFor(() =>
      expect(view.container.querySelector('[data-task-ref="t-thread"]')).toBeTruthy(),
    );
    flush(() => fireEvent.click(button(view, "Open Task: Linked thread")));
    await waitFor(() => expect(view.getByRole("button", { name: "Back to Scout" })).toBeTruthy());
    expect(history.state).toMatchObject({
      chat: "g1",
      nehaOverlay: { kind: "thread", thread: "th1" },
    });
    expect(androidSaysRoot()).toBe(false);

    history.back();
    await waitFor(() => expect(view.queryByRole("button", { name: "Back to Scout" })).toBeNull());
    await waitFor(() =>
      expect(view.getByRole("heading", { level: 1 }).textContent).toContain("Scout"),
    );
    expect(view.container.querySelector<HTMLTextAreaElement>("textarea")?.value).toBe(
      "keep this draft",
    );
    expect(history.state?.chat).toBe(space.chat.id);
    expect(androidSaysRoot()).toBe(false);

    history.back();
    await waitFor(() => expect(androidSaysRoot()).toBe(true));
    expect(rosterRow(view, "Scout")).toBeTruthy();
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
    history.replaceState(null, "", "/settings/members");
    mobile();
    const before = history.length;
    const view = renderApp();

    // The Console card's link lands on the dialog with the Space root beneath
    // it: one step pushed over the entry the page loaded.
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    expect(history.length).toBe(before + 1);
    expect(location.pathname).toBe("/settings/members");
    expect(history.state?.settings).toBe(true);
    expect(history.state?.section).toBe("members");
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

  it("lands a historical General address on Members, the pane that owns its content", async () => {
    history.replaceState(null, "", "/settings/general");
    const view = renderApp();

    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    // General is retired: its Space name and member governance live in Members,
    // so the address follows in place instead of stranding the reader.
    expect(location.pathname).toBe("/settings/members");
    expect(history.state?.section).toBe("members");
    expect(
      view.baseElement
        .querySelector('.settings__item[data-section="members"]')
        ?.getAttribute("aria-current"),
    ).toBe("page");
  });

  it("falls back to Members for a Settings section this build does not know", async () => {
    history.replaceState(null, "", "/settings/not-a-section");
    mobile();
    const view = renderApp();

    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    expect(location.pathname).toBe("/settings/members");
    expect(history.state?.section).toBe("members");
  });

  it("leaves the root address when Settings closes on a wide window", async () => {
    history.replaceState(null, "", "/settings/members");
    const view = renderApp();
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    expect(location.pathname).toBe("/settings/members");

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

describe("the Board route's return view", () => {
  useView();

  function openTaskBoard(): void {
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
    const message = {
      id: "m1",
      chat: "board1",
      author: { kind: "user" as const, id: "u1" },
      acting: null,
      text: "Prep launch",
      at: "2026-01-01T09:00:00.000Z",
      seq: "m1",
      run: null,
      file: null,
    };
    space.groupMessages = [message];
    space.groupThreads = [
      {
        thread: {
          id: message.id,
          chat: message.chat,
          author: message.author,
          preview: message.text,
          created: message.at,
          created_seq: message.seq,
          reply_count: 0,
          latest: null,
          participants: [message.author],
          last_activity: message.at,
          last_activity_seq: message.seq,
        },
        status: "idle",
      },
    ];
    space.tasks = [
      {
        task: "t1",
        group: "board1",
        root_message: "m1",
        thread: "m1",
        owner: "u1",
        assignee: null,
        tags: [],
        needs: [],
        state: "ready",
        active_run: null,
        claimed_by: null,
        created: "2026-01-01T09:00:00.000Z",
        changed_seq: "m1",
      },
    ];
  }

  function boardBack(view: ReturnType<typeof renderApp>): HTMLButtonElement {
    return element<HTMLButtonElement>(view, ".board-view .page__back");
  }

  async function openBoardFromScopeMenu(view: ReturnType<typeof renderApp>): Promise<void> {
    flush(() => fireEvent.click(element(view, ".all-tasks [data-board-scope-trigger]")));
    const item = await waitFor(() => {
      const found = [
        ...document.querySelectorAll<HTMLButtonElement>("[data-board-scope-item]"),
      ].find((candidate) => candidate.textContent?.includes("Launch Board"));
      if (!found) throw new Error("the Board scope menu has no Launch Board item");
      return found;
    });
    flush(() => fireEvent.click(item));
  }

  it("returns a closed Board to the surface that opened it on a wide window", async () => {
    openTaskBoard();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());

    // Opened from Chats through the Roster: Back returns to Chats instead of
    // forcing the Boards list.
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    flush(() => fireEvent.click(boardBack(view)));
    await waitFor(() => expect(view.container.querySelector(".board-view")).toBeNull());
    expect(view.container.querySelector(".boards-page")).toBeNull();
    expect(view.container.querySelector(".chat__head, .select-chat")).toBeTruthy();

    // Opened from All Tasks through its scope menu: Back returns to All Tasks.
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, "[data-board-scope-trigger]")).toBeTruthy());
    flush(() => fireEvent.click(element(view, "[data-board-scope-trigger]")));
    const allTasks = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-board-scope-item="all"]');
      if (!found) throw new Error("no All Tasks scope item");
      return found;
    });
    flush(() => fireEvent.click(allTasks));
    await waitFor(() => expect(element(view, ".all-tasks")).toBeTruthy());
    await openBoardFromScopeMenu(view);
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    flush(() => fireEvent.click(boardBack(view)));
    await waitFor(() => expect(element(view, ".all-tasks")).toBeTruthy());
    expect(view.container.querySelector(".board-view")).toBeNull();
  });

  it("steps a phone's Board Back through the history entry it came from", async () => {
    history.replaceState(null, "");
    mobile();
    openTaskBoard();
    const view = renderApp();
    await waitFor(() => expect(rosterRow(view, "Launch Board")).toBeTruthy());
    flush(() => fireEvent.click(rosterRow(view, "Launch Board")));
    await waitFor(() => expect(element(view, ".board-view .board-scope__label")).toBeTruthy());
    expect(history.state?.view).toBe("board");
    const before = history.length;
    flush(() => fireEvent.click(boardBack(view)));
    await waitFor(() => expect(view.container.querySelector(".board-view")).toBeNull());
    expect(view.container.querySelector(".chat__head, .select-chat")).toBeTruthy();
    expect(view.container.querySelector(".all-tasks")).toBeNull();
    expect(history.length).toBe(before);
  });
});

describe("the Android Console back contract", () => {
  afterEach(() => history.replaceState(null, "", "/"));

  it("prefers the Navigation API when the WebView has it", () => {
    expect(consoleSaysCanBack({ navigation: { canGoBack: true }, state: null })).toBe(true);
    expect(
      consoleSaysCanBack({
        navigation: { canGoBack: false },
        state: { surface: "console", step: 3, entry: true },
        length: 3,
      }),
    ).toBe(false);
  });

  it("uses the Console step, never the history length, on an old WebView", () => {
    expect(
      consoleSaysCanBack({ state: { surface: "console", step: 1, entry: false }, length: 2 }),
    ).toBe(true);
    expect(
      consoleSaysCanBack({ state: { surface: "console", step: 0, entry: false }, length: 2 }),
    ).toBe(false);
    // The length includes the forward stack; after stepping back to the first
    // entry it stays above 1, so only the step can stop the loop.
    expect(
      consoleSaysCanBack({ state: { surface: "console", step: 0, entry: false }, length: 3 }),
    ).toBe(false);
  });

  it("answers false for a missing or non-Console state", () => {
    expect(consoleSaysCanBack({ state: null, length: 2 })).toBe(false);
    expect(consoleSaysCanBack({ state: { chat: "c1" }, length: 2 })).toBe(false);
  });

  it("steps out of a pushed Console entry without looping at the first one", () => {
    const first = { surface: "console", step: 0, entry: false };
    let state = first;
    let length = 1;
    expect(consoleSaysCanBack({ state, length })).toBe(false);

    // pushState writes step 1 and grows the history.
    state = { surface: "console", step: 1, entry: false };
    length = 2;
    expect(consoleSaysCanBack({ state, length })).toBe(true);

    // Back returns to the first entry; the forward stack keeps length at 2.
    state = first;
    expect(consoleSaysCanBack({ state, length })).toBe(false);
  });

  it("follows the history state the Console UI writes through a real back", async () => {
    history.replaceState(null, "", "/console/account");
    seedConsoleHistory();
    expect(consoleSaysCanBack({ state: history.state, length: history.length })).toBe(false);

    pushConsoleHistory("/console/spaces");
    expect(consoleSaysCanBack({ state: history.state, length: history.length })).toBe(true);

    history.back();
    await waitFor(() => expect(history.state?.step).toBe(0));
    expect(history.state?.surface).toBe("console");
    expect(consoleSaysCanBack({ state: history.state, length: history.length })).toBe(false);
  });

  it("treats a request dialog over the Chats root as an in-app step", () => {
    history.replaceState(
      {
        nehaDialog: true,
        nehaBoardInbox: true,
        nehaBoardInboxSession: "test",
      },
      "",
    );
    expect(androidSaysRoot()).toBe(false);
  });

  it("treats an open Run details card as an in-app step", () => {
    history.replaceState(
      {
        nehaDialog: true,
        nehaRunDetails: "run-1",
        nehaRunDetailsSession: "s",
      },
      "",
    );
    expect(androidSaysRoot()).toBe(false);
  });
});

describe("the host shell's root handoff to the Console", () => {
  useView();

  it("keeps `?space=` on the root for the Console instead of replacing it", async () => {
    history.replaceState({}, "", "/?space=space-1");
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    const handoff = "https://work.example.test/__auth?code=handoff-code";
    const account = {
      id: "a1",
      email: "ada@example.test",
      username: null,
      email_verified: true,
      display_name: "Ada",
      is_operator: false,
      space_quota: 1,
      status: "active",
      created_at: 0,
    };
    const hostConfig = {
      initialized: true,
      ux_mode: "multi",
      address_mode: "single_origin",
      deployment_mode: "standalone",
      require_email: true,
      email_delivery: false,
      email_otp_enabled: false,
      registration_mode: "invite_only",
      default_space_quota: 0,
      passkey_enabled: false,
      default_space_id: null,
      root_origin: window.location.origin,
      domain: "neha.test",
      password_login: true,
      external_providers: [],
      account,
      console: {
        default_section: "spaces",
        spaces: { visible: true, can_create: true },
        invitations: { received: false, can_join_by_link: false, pending_count: 0 },
        account: {
          credentials: true,
          email: true,
          external_identities: false,
          sessions: true,
          devices: true,
        },
      },
    };
    const json = (body: unknown): Response =>
      new Response(JSON.stringify(body), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") return json(hostConfig);
      if (path === "/api/host/spaces") {
        return json({
          spaces: [
            {
              id: "space-1",
              owner_account_id: account.id,
              address: "work",
              name: "Work",
              owner_email: account.email,
              status: "active",
              role: "owner",
            },
          ],
        });
      }
      if (path === "/api/host/spaces/space-1/enter") return json({ url: handoff });
      throw new Error(`unexpected request ${path}`);
    });

    renderApp({
      deployment: {
        ux_mode: "multi",
        address_mode: "subdomain",
        deployment_mode: "standalone",
        default_space_id: null,
        root_origin: window.location.origin,
        account,
      },
    });

    await waitFor(() => expect(assign).toHaveBeenCalledWith(handoff));
  });
});

describe("shared auth address cleanup with Console history state", () => {
  afterEach(() => history.replaceState(null, "", "/"));

  it("keeps the Console's history state while clearing oauth params and the fragment", () => {
    history.replaceState(
      { surface: "console", step: 2, entry: false },
      "",
      "/console/account?oauth_pending=wait-1&oauth_error=cancelled&keep=1#fragment",
    );

    clearOAuthError();
    expect(history.state).toEqual({ surface: "console", step: 2, entry: false });
    expect(new URLSearchParams(location.search).has("oauth_error")).toBe(false);
    expect(new URLSearchParams(location.search).get("oauth_pending")).toBe("wait-1");
    expect(new URLSearchParams(location.search).get("keep")).toBe("1");

    clearOAuthPending();
    expect(history.state).toEqual({ surface: "console", step: 2, entry: false });
    expect(new URLSearchParams(location.search).has("oauth_pending")).toBe(false);
    expect(location.hash).toBe("#fragment");

    clearFragment();
    expect(history.state).toEqual({ surface: "console", step: 2, entry: false });
    expect(location.hash).toBe("");
    expect(location.pathname).toBe("/console/account");
    expect(new URLSearchParams(location.search).get("keep")).toBe("1");
  });

  it("continues from the kept step and steps back from it after cleanup", async () => {
    history.replaceState({ surface: "console", step: 0, entry: false }, "", "/console/spaces");
    pushConsoleHistory("/console/admin");
    pushConsoleHistory("/console/account?oauth_error=cancelled#fragment");
    expect(history.state).toEqual({ surface: "console", step: 2, entry: false });

    clearOAuthError();
    clearFragment();
    expect(history.state).toEqual({ surface: "console", step: 2, entry: false });

    pushConsoleHistory("/console/invitations");
    expect(history.state).toEqual({ surface: "console", step: 3, entry: false });
    expect(consoleSaysCanBack({ state: history.state, length: history.length })).toBe(true);

    history.back();
    await waitFor(() => expect(history.state?.step).toBe(2));
    expect(history.state).toEqual({ surface: "console", step: 2, entry: false });
    expect(location.pathname).toBe("/console/account");
    expect(consoleSaysCanBack({ state: history.state, length: history.length })).toBe(true);

    history.back();
    await waitFor(() => expect(history.state?.step).toBe(1));
    expect(consoleSaysCanBack({ state: history.state, length: history.length })).toBe(true);

    history.back();
    await waitFor(() => expect(history.state?.step).toBe(0));
    expect(consoleSaysCanBack({ state: history.state, length: history.length })).toBe(false);
  });
});
