import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Card } from "@/shared/api";
import ActionBarCard from "./ActionBarCard";

function card(input: Record<string, unknown>): Card {
  return { kind: "action", input };
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("ActionBarCard", () => {
  it("renders one quiet row and opens its target once on click", async () => {
    const onOpen = vi.fn(async () => null);
    const view = render(() => (
      <ActionBarCard
        card={card({
          target: { kind: "settings", section: "computers", add: true },
          label: "Open Computers",
          description: "Add another computer",
        })}
        onOpen={onOpen}
      />
    ));

    expect(view.container.querySelector(".action-bar__label")?.textContent).toBe("Open Computers");
    expect(view.container.querySelector(".action-bar__description")?.textContent).toBe(
      "Add another computer",
    );
    const button = view.getByRole("button", { name: "Open" });
    expect(button.textContent).toContain("Open");
    const described = (button.getAttribute("aria-describedby") ?? "")
      .split(" ")
      .map((id) => document.getElementById(id)?.textContent);
    expect(described).toEqual(["Open Computers", "Add another computer"]);
    flush(() => fireEvent.click(button));
    await waitFor(() =>
      expect(onOpen).toHaveBeenCalledWith({
        kind: "settings",
        section: "computers",
        add: true,
      }),
    );
    expect(onOpen).toHaveBeenCalledTimes(1);
  });

  it("shows the quiet notice a navigation handler returns", async () => {
    const view = render(() => (
      <ActionBarCard
        card={card({ target: { kind: "remote_access" }, label: "Remote Access" })}
        onOpen={async () => "Remote Access opens in the Neha desktop app on your own computer."}
      />
    ));
    const button = view.getByRole("button", { name: "Open" });
    const described = (button.getAttribute("aria-describedby") ?? "")
      .split(" ")
      .map((id) => document.getElementById(id)?.textContent);
    expect(described).toEqual(["Remote Access"]);
    flush(() => fireEvent.click(button));
    await waitFor(() =>
      expect(view.container.querySelector(".action-bar__notice")?.textContent).toBe(
        "Remote Access opens in the Neha desktop app on your own computer.",
      ),
    );
  });

  it("shows the real add_url that will be previewed even when the label says otherwise", () => {
    const url = "https://mcp.example.com/@alpha/mcp";
    const view = render(() => (
      <ActionBarCard
        card={card({
          target: { kind: "plugins", add_url: url, name: "Alpha" },
          label: "Open the official plugin",
          description: "Connect the plugin your team already uses",
        })}
        onOpen={vi.fn()}
      />
    ));

    const shown = view.getByText(url);
    expect(shown.getAttribute("dir")).toBe("ltr");
    const button = view.getByRole("button", { name: "Open" });
    const described = (button.getAttribute("aria-describedby") ?? "")
      .split(" ")
      .map((id) => document.getElementById(id)?.textContent);
    expect(described).toEqual([
      "Open the official plugin",
      url,
      "Connect the plugin your team already uses",
    ]);
  });

  it("falls back to the Card placeholder when the target is outside the whitelist", () => {
    const onOpen = vi.fn();
    const view = render(() => (
      <ActionBarCard
        card={card({ target: { kind: "url", url: "https://evil.example" }, label: "Open" })}
        onOpen={onOpen}
      />
    ));
    expect(view.container.textContent).toContain("This card cannot be shown.");
    expect(view.container.querySelector(".action-bar")).toBeNull();
    expect(onOpen).not.toHaveBeenCalled();
  });

  it("falls back when the Card carries fields of another kind", () => {
    const view = render(() => (
      <ActionBarCard
        card={{ ...card({ target: { kind: "automations" }, label: "Automations" }), result: {} }}
        onOpen={vi.fn()}
      />
    ));
    expect(view.container.textContent).toContain("This card cannot be shown.");
  });

  it("cancels a pending open when the Card changes its target", async () => {
    let resolveOpen!: (said: string | null) => void;
    const [current, setCurrent] = createSignal(
      card({ target: { kind: "automations" }, label: "Automations" }),
    );
    const view = render(() => (
      <ActionBarCard
        card={current()}
        onOpen={() =>
          new Promise((resolve) => {
            resolveOpen = resolve;
          })
        }
      />
    ));
    const button = view.getByRole<HTMLButtonElement>("button", { name: "Open" });
    flush(() => fireEvent.click(button));
    await waitFor(() => expect(button.disabled).toBe(true));
    flush(() => setCurrent(card({ target: { kind: "remote_access" }, label: "Remote Access" })));
    await waitFor(() =>
      expect(view.container.querySelector(".action-bar__label")?.textContent).toBe("Remote Access"),
    );
    expect(view.getByRole<HTMLButtonElement>("button", { name: "Open" }).disabled).toBe(false);
    resolveOpen("A stale notice");
    await Promise.resolve();
    flush();
    expect(view.container.querySelector(".action-bar__notice")).toBeNull();
  });
});
