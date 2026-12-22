import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Commands,
  StoredWebSearchConfig,
  WebSearchConfigView,
  WebSearchSettingsView,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import WebSearchSection from "./WebSearchSection";

function config(overrides: Partial<WebSearchConfigView> = {}): WebSearchConfigView {
  return { mode: "auto", provider: "deepseek", has_api_key: true, ...overrides };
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

// A command surface that answers the read and records each write, applying
// the write to the next read so the summary reflects what was saved.
function fakeCommands(initial: WebSearchSettingsView, options: { failRead?: boolean } = {}) {
  let current = initial;
  let failRead = options.failRead ?? false;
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
    if (name !== "space_web_search_set" && name !== "personal_web_search_set") {
      throw new Error(`unexpected command ${name}`);
    }
    const request = args as {
      config: StoredWebSearchConfig;
      api_key?: string;
      clear_api_key: boolean;
    };
    const stored: WebSearchConfigView = {
      mode: request.config.mode,
      provider: request.config.provider,
      has_api_key:
        request.api_key !== undefined
          ? true
          : request.clear_api_key
            ? false
            : current.space.has_api_key,
    };
    current =
      name === "space_web_search_set"
        ? { ...current, space: stored, effective: stored }
        : { ...current, personal: stored };
    return current;
  });
  return { commands: { command } as unknown as Commands, command, calls };
}

function renderSection(
  commands: Commands,
  scope: "space" | "personal" = "space",
  onNote = vi.fn(),
) {
  return render(() => <WebSearchSection scope={scope} shown commands={commands} onNote={onNote} />);
}

function expand(view: ReturnType<typeof render>) {
  const trigger = view.container.querySelector<HTMLElement>(
    ".web-search__fold .disclosure__trigger",
  );
  if (!trigger) throw new Error("missing Web search summary");
  flush(() => fireEvent.click(trigger));
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("WebSearchSection", () => {
  it("shows the current choice folded and saves a new mode", async () => {
    const { commands, command, calls } = fakeCommands(settings());
    const onNote = vi.fn();
    const view = renderSection(commands, "space", onNote);
    const summary = () =>
      view.container.querySelector<HTMLElement>('[data-web-search-summary="space"]')?.textContent ??
      "";

    await waitFor(() => expect(summary()).toBe("Automatic · DeepSeek Search · key saved"));
    await waitFor(() => expect(command).toHaveBeenCalledWith("web_search_get"));
    // The key itself is never in the view: only whether one is saved.
    expect(view.container.textContent).not.toContain("sk-");

    expand(view);
    const off = view.container.querySelector<HTMLInputElement>(
      'input[name="web_search_mode_space"][value="off"]',
    );
    if (!off) throw new Error("missing Off mode");
    flush(() => fireEvent.click(off));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));

    await waitFor(() => expect(summary()).toBe("Off"));
    expect(calls.at(-1)).toEqual({
      name: "space_web_search_set",
      args: {
        config: { mode: "off", provider: "deepseek" },
        clear_api_key: false,
      },
    });
    expect(onNote).toHaveBeenCalledWith("settings.webSearch.saved");
  });

  it("sends a new key as a write and clears a saved key when asked", async () => {
    const { commands, calls } = fakeCommands(settings());
    const view = renderSection(commands);
    await waitFor(() =>
      expect(view.container.querySelector('[data-web-search-summary="space"]')?.textContent).toBe(
        "Automatic · DeepSeek Search · key saved",
      ),
    );

    expand(view);
    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="web_search_api_key"]',
    );
    if (!input) throw new Error("missing key field");
    expect(input.type).toBe("password");
    flush(() => fireEvent.input(input, { target: { value: "sk-new-key" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    await waitFor(() =>
      expect(calls.some((call) => call.name === "space_web_search_set")).toBe(true),
    );
    expect(calls.at(-1)).toEqual({
      name: "space_web_search_set",
      args: {
        config: { mode: "auto", provider: "deepseek" },
        api_key: "sk-new-key",
        clear_api_key: false,
      },
    });

    // Saving closes the fold; reopen it and clear the saved key: the key field
    // disables and the write carries clear_api_key without an api_key.
    await waitFor(() =>
      expect(
        view.container
          .querySelector(".web-search__fold .disclosure__trigger")
          ?.getAttribute("aria-expanded"),
      ).toBe("false"),
    );
    expand(view);
    flush(() => fireEvent.click(view.getByLabelText("Remove the saved key")));
    const cleared = view.container.querySelector<HTMLInputElement>(
      'input[name="web_search_api_key"]',
    );
    expect(cleared?.disabled).toBe(true);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    await waitFor(() =>
      expect(calls.at(-1)?.args).toEqual({
        config: { mode: "auto", provider: "deepseek" },
        clear_api_key: true,
      }),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-web-search-summary="space"]')?.textContent).toBe(
        "Automatic · DeepSeek Search · no key",
      ),
    );
  });

  it("stays read-only without edit permission", async () => {
    const { commands } = fakeCommands(
      settings({ can_edit_space: false, effective: config({ mode: "prefer_native" }) }),
    );
    const view = renderSection(commands);
    await waitFor(() =>
      expect(view.container.querySelector('[data-web-search-summary="space"]')?.textContent).toBe(
        "Automatic · DeepSeek Search · key saved",
      ),
    );
    expand(view);
    expect(view.getByText("Only a Space Admin can change web search settings.")).toBeTruthy();
    expect(view.queryByRole("button", { name: "Save" })).toBeNull();
    expect(view.container.querySelector('input[name="web_search_api_key"]')).toBeNull();
  });

  it("offers a retry when the read fails", async () => {
    const { commands, command } = fakeCommands(settings(), { failRead: true });
    const view = renderSection(commands);
    await waitFor(() =>
      expect(view.container.querySelector('[data-web-search-summary="space"]')?.textContent).toBe(
        "Unavailable",
      ),
    );
    expand(view);
    expect(view.getByText("Web search settings could not be read.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() =>
      expect(view.container.querySelector('[data-web-search-summary="space"]')?.textContent).toBe(
        "Automatic · DeepSeek Search · key saved",
      ),
    );
    expect(command.mock.calls.filter(([name]) => name === "web_search_get")).toHaveLength(2);
  });
});
