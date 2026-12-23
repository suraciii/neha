import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Commands,
  StoredWebSearchConfig,
  WebSearchConfigView,
  WebSearchSettingsView,
  WebSearchTestResult,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import WebSearchSection from "./WebSearchSection";

function config(overrides: Partial<WebSearchConfigView> = {}): WebSearchConfigView {
  return {
    mode: "auto",
    provider: "deepseek",
    has_api_key: true,
    has_dedicated_key: true,
    ...overrides,
  };
}

function settings(overrides: Partial<WebSearchSettingsView> = {}): WebSearchSettingsView {
  return {
    space: config(),
    personal: config({ mode: "prefer_native", provider: "auto", has_api_key: false }),
    effective: config(),
    can_edit_space: true,
    can_edit_personal: true,
    can_configure: true,
    ...overrides,
  };
}

const okResult: WebSearchTestResult = {
  ok: true,
  provider: "deepseek",
  provider_name: "DeepSeek Search",
  result_count: 3,
};

// A command surface that answers the read and records each write, applying the
// write to the next read so the row reflects what was saved. The server drops a
// saved key when the service or base URL changes, so the fake does the same.
function fakeCommands(
  initial: WebSearchSettingsView,
  options: {
    failRead?: boolean;
    failWrite?: boolean;
    testResults?: WebSearchTestResult[];
  } = {},
) {
  let current = initial;
  let failRead = options.failRead ?? false;
  let failWrite = options.failWrite ?? false;
  const tests = [...(options.testResults ?? [okResult])];
  const calls: { name: string; args: unknown }[] = [];
  const command = vi.fn(async (name: string, args?: unknown) => {
    calls.push({ name, args });
    if (name === "web_search_get") {
      if (failRead) {
        failRead = false;
        throw new Error("read failed");
      }
      return current;
    }
    if (name === "web_search_test") {
      return tests.length > 1 ? (tests.shift() as WebSearchTestResult) : tests[0];
    }
    if (name !== "space_web_search_set" && name !== "personal_web_search_set") {
      throw new Error(`unexpected command ${name}`);
    }
    if (failWrite) {
      failWrite = false;
      throw new Error("write failed");
    }
    const request = args as {
      config: StoredWebSearchConfig;
      api_key?: string;
      clear_api_key: boolean;
    };
    const previous = name === "space_web_search_set" ? current.space : current.personal;
    const slotChanged =
      previous === undefined ||
      previous.provider !== request.config.provider ||
      (previous.base_url ?? "") !== (request.config.base_url ?? "");
    const hasApiKey =
      request.config.provider === "searxng"
        ? false
        : request.api_key !== undefined
          ? true
          : request.clear_api_key || slotChanged
            ? false
            : previous.has_api_key;
    const stored: WebSearchConfigView = {
      mode: request.config.mode,
      provider: request.config.provider,
      ...(request.config.base_url === undefined ? {} : { base_url: request.config.base_url }),
      has_api_key: hasApiKey,
      has_dedicated_key: hasApiKey,
    };
    current =
      name === "space_web_search_set"
        ? { ...current, space: stored, effective: stored }
        : { ...current, personal: stored };
    return current;
  });
  return {
    commands: { command } as unknown as Commands,
    command,
    calls,
    failNextWrite: () => {
      failWrite = true;
    },
    view: () => current,
  };
}

function renderSection(
  commands: Commands,
  scope: "space" | "personal" = "space",
  onNote = vi.fn(),
) {
  return render(() => <WebSearchSection scope={scope} shown commands={commands} onNote={onNote} />);
}

function summaryOf(view: ReturnType<typeof render>, scope: "space" | "personal" = "space") {
  return (
    view.container.querySelector<HTMLElement>(`[data-web-search-summary="${scope}"]`)
      ?.textContent ?? ""
  );
}

function toggleOf() {
  return screen.getByRole("switch", { name: "Web search" }) as HTMLInputElement;
}

function openDialog() {
  flush(() => fireEvent.click(screen.getByRole("button", { name: "Change how Bots search" })));
  return waitFor(() => screen.getByRole("dialog"));
}

function dialogButton(name: string | RegExp) {
  return within(screen.getByRole("dialog")).getByRole("button", { name });
}

function chooseDirect(dialog: HTMLElement) {
  flush(() =>
    fireEvent.click(within(dialog).getByRole("radio", { name: /Use one search service/ })),
  );
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("WebSearchSection", () => {
  it("names the saved service and hides the method row while search is off", async () => {
    const { commands, calls, view: state } = fakeCommands(settings());
    const onNote = vi.fn();
    const view = renderSection(commands, "space", onNote);

    await waitFor(() => expect(summaryOf(view)).toBe("DeepSeek Search"));
    // The key itself is never in the view: only whether one is saved.
    expect(view.container.textContent).not.toContain("sk-");
    expect(view.container.textContent).not.toContain("Runs you start here use:");

    flush(() => fireEvent.click(toggleOf()));
    await waitFor(() => expect(toggleOf().checked).toBe(false));
    await waitFor(() => expect(toggleOf().disabled).toBe(false));
    expect(calls.at(-1)).toEqual({
      name: "space_web_search_set",
      args: { config: { mode: "off", provider: "deepseek" }, clear_api_key: false },
    });
    // Off keeps the saved service and sealed key, so switching back on returns
    // to the method that was in use, and the pane says what else stops.
    expect(toggleOf().checked).toBe(false);
    expect(state().space).toEqual({ ...config(), mode: "off" });
    expect(summaryOf(view)).toBe("");
    expect(view.container.textContent).toContain("Bots can't search the web or read web pages.");
    expect(onNote).not.toHaveBeenCalledWith("settings.webSearch.saved");

    flush(() => fireEvent.click(toggleOf()));
    await waitFor(() => expect(summaryOf(view)).toBe("DeepSeek Search"));
    expect(calls.at(-1)).toEqual({
      name: "space_web_search_set",
      args: { config: { mode: "auto", provider: "deepseek" }, clear_api_key: false },
    });
    expect(onNote).toHaveBeenCalledWith("settings.webSearch.saved");
  });

  it("restores the switch and offers a retry when the write is refused", async () => {
    const { commands, view: state, failNextWrite } = fakeCommands(settings());
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("DeepSeek Search"));

    failNextWrite();
    flush(() => fireEvent.click(toggleOf()));
    const banner = await waitFor(() => view.getByRole("alert"));
    // A refused write is reported in the shared safe wording, never with the
    // transport's own text.
    expect(banner.textContent).toContain("The Space cannot complete this request.");
    // The refused edit is written back, so the switch never claims a state the
    // server does not hold.
    expect(toggleOf().checked).toBe(true);
    expect(state().space.mode).toBe("auto");

    flush(() => fireEvent.click(within(banner).getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(toggleOf().checked).toBe(false));
    expect(state().space.mode).toBe("off");
  });

  it("saves the service chosen in the dialog and closes it", async () => {
    const { commands, calls } = fakeCommands(
      settings({
        space: config({ provider: "auto", has_api_key: false, has_dedicated_key: false }),
      }),
    );
    const onNote = vi.fn();
    const view = renderSection(commands, "space", onNote);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic"));

    const dialog = await openDialog();
    // The dialog edits a draft: the row keeps naming what is saved.
    expect(summaryOf(view)).toBe("Automatic");
    chooseDirect(dialog);
    flush(() =>
      fireEvent.change(within(dialog).getByRole("combobox"), { target: { value: "tavily" } }),
    );
    flush(() => fireEvent.click(dialogButton("Save")));

    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    await waitFor(() => expect(summaryOf(view)).toBe("Tavily"));
    expect(calls.filter((call) => call.name === "space_web_search_set").at(-1)?.args).toEqual({
      config: { mode: "auto", provider: "tavily" },
      clear_api_key: false,
    });
    expect(onNote).toHaveBeenCalledWith("settings.webSearch.saved");
  });

  it("keeps the dialog open to report a test, and tests the saved settings", async () => {
    const { commands, calls } = fakeCommands(settings());
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("DeepSeek Search"));

    await openDialog();
    flush(() => fireEvent.click(dialogButton("Test")));
    await waitFor(() =>
      expect(screen.getByRole("dialog").querySelector('[data-web-search-test="ok"]')).toBeTruthy(),
    );
    expect(
      screen.getByRole("dialog").querySelector('[data-web-search-test="ok"]')?.textContent,
    ).toContain("DeepSeek Search returned 3 results.");
    // A clean draft tests without writing, and testing never closes the dialog.
    expect(calls.filter((call) => call.name === "space_web_search_set")).toHaveLength(0);
    expect(calls.at(-1)).toEqual({ name: "web_search_test", args: { personal: false } });
    expect(screen.getByRole("dialog")).toBeTruthy();
  });

  it("applies the draft before testing it and reports the failure with a retry", async () => {
    const failure: WebSearchTestResult = {
      ok: false,
      provider: "tavily",
      provider_name: "Tavily",
      result_count: 0,
      error: "Tavily rejected the key.",
    };
    const { commands, calls } = fakeCommands(
      settings({ space: config({ has_api_key: false, has_dedicated_key: false }) }),
      { testResults: [failure, okResult] },
    );
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("DeepSeek Search"));

    const dialog = await openDialog();
    // The test chooses a keyed service with no saved key, so nothing is
    // rebound and the draft applies straight away.
    chooseDirect(dialog);
    flush(() =>
      fireEvent.change(within(dialog).getByRole("combobox"), { target: { value: "tavily" } }),
    );
    flush(() => fireEvent.click(dialogButton("Save and test")));

    await waitFor(() =>
      expect(
        screen.getByRole("dialog").querySelector('[data-web-search-test="error"]'),
      ).toBeTruthy(),
    );
    const banner = screen
      .getByRole("dialog")
      .querySelector<HTMLElement>('[data-web-search-test="error"]');
    expect(banner?.textContent).toContain("Tavily rejected the key.");
    expect(calls.filter((call) => call.name === "space_web_search_set")).toHaveLength(1);
    expect(calls.filter((call) => call.name === "web_search_test")).toHaveLength(1);

    flush(() =>
      fireEvent.click(within(banner as HTMLElement).getByRole("button", { name: "Test again" })),
    );
    await waitFor(() =>
      expect(screen.getByRole("dialog").querySelector('[data-web-search-test="ok"]')).toBeTruthy(),
    );
    // The retry tests what is now saved instead of writing the draft again.
    expect(calls.filter((call) => call.name === "space_web_search_set")).toHaveLength(1);
  });

  it("asks before a save that drops a key bound to another service", async () => {
    const { commands, calls } = fakeCommands(settings());
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("DeepSeek Search"));

    const dialog = await openDialog();
    expect(within(dialog).getByText("A key is saved. Leave this empty to keep it.")).toBeTruthy();
    flush(() =>
      fireEvent.change(within(dialog).getByRole("combobox"), { target: { value: "tavily" } }),
    );
    expect(
      screen.getByText("Saving removes the DeepSeek Search key saved for the previous service."),
    ).toBeTruthy();

    flush(() => fireEvent.click(dialogButton("Save")));
    const confirm = await waitFor(() => screen.getByRole("alertdialog"));
    expect(confirm.textContent).toContain("Remove the saved key?");
    expect(calls.filter((call) => call.name === "space_web_search_set")).toHaveLength(0);

    flush(() =>
      fireEvent.click(within(confirm).getByRole("button", { name: "Save and remove it" })),
    );
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(calls.filter((call) => call.name === "space_web_search_set")[0]?.args).toEqual({
      config: { mode: "auto", provider: "tavily" },
      clear_api_key: false,
    });
  });

  it("validates the SearXNG base URL before writing", async () => {
    const { commands, calls } = fakeCommands(settings({ space: config({ provider: "auto" }) }));
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic"));

    const dialog = await openDialog();
    chooseDirect(dialog);
    flush(() =>
      fireEvent.change(within(dialog).getByRole("combobox"), { target: { value: "searxng" } }),
    );
    flush(() => fireEvent.click(dialogButton("Save")));
    expect(within(dialog).getByText("Enter the SearXNG base URL.")).toBeTruthy();
    expect(calls.filter((call) => call.name === "space_web_search_set")).toHaveLength(0);

    const baseUrl = within(dialog).getByRole("textbox", { name: "SearXNG base URL" });
    flush(() => fireEvent.input(baseUrl, { target: { value: "ftp://search.example.com/" } }));
    flush(() => fireEvent.click(dialogButton("Save")));
    expect(
      within(dialog).getByText(
        "Enter an http:// or https:// URL without credentials, a query, or a fragment.",
      ),
    ).toBeTruthy();
    expect(calls.filter((call) => call.name === "space_web_search_set")).toHaveLength(0);
  });

  it("keeps unsaved changes behind a confirmation", async () => {
    const { commands } = fakeCommands(settings({ space: config({ provider: "auto" }) }));
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic"));

    const dialog = await openDialog();
    chooseDirect(dialog);
    flush(() =>
      fireEvent.change(within(dialog).getByRole("combobox"), { target: { value: "brave" } }),
    );
    flush(() => closeShortcutLayer());

    const confirm = await waitFor(() => screen.getByRole("alertdialog"));
    expect(confirm.textContent).toContain("Discard unsaved changes?");
    flush(() => fireEvent.click(within(confirm).getByRole("button", { name: "Keep editing" })));
    await waitFor(() => expect(screen.queryByRole("alertdialog")).toBeNull());
    expect(screen.getByRole("dialog")).toBeTruthy();
    expect(summaryOf(view)).toBe("Automatic");

    flush(() => closeShortcutLayer());
    const again = await waitFor(() => screen.getByRole("alertdialog"));
    flush(() => fireEvent.click(within(again).getByRole("button", { name: "Discard changes" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("shows the method read-only to a reader who cannot edit it", async () => {
    const { commands } = fakeCommands(
      settings({
        can_edit_space: false,
        can_edit_personal: false,
        can_configure: false,
        personal: undefined,
        space: config({ provider: "auto", has_api_key: false, has_dedicated_key: false }),
        deployment: config({ provider: "tavily" }),
        effective: config({ provider: "tavily" }),
      }),
    );
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic"));
    expect(view.container.textContent).toContain("Runs you start here use: Tavily · key saved");
    expect(screen.queryByRole("switch", { name: "Web search" })).toBeNull();
    expect(view.container.textContent).toContain(
      "Only a Space Admin can change web search settings.",
    );
  });

  it("describes a Personal override without claiming the caller's search is off", async () => {
    const personal = config({ provider: "brave" });
    const { commands } = fakeCommands(
      settings({ space: config({ mode: "off" }), personal, effective: personal }),
    );
    const view = renderSection(commands);
    await waitFor(() => expect(toggleOf().checked).toBe(false));
    const source = toggleOf().getAttribute("aria-describedby");
    expect(document.getElementById(source ?? "")?.textContent).toContain("Brave");
    expect(view.container.querySelectorAll(".web-search__note")).toHaveLength(1);
  });

  it("keeps the personal profile unavailable without offering a switch", async () => {
    const { commands } = fakeCommands(settings({ personal: undefined }));
    const view = renderSection(commands, "personal");
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Personal web search is not available in this Space.",
      ),
    );
    expect(screen.queryByRole("switch", { name: "Web search" })).toBeNull();
  });
});
