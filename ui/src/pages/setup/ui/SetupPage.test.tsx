import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Account, CatalogVendor, Model, Provider } from "@/shared/api";
import { botColour, botShape } from "@/shared/ui/BotAvatar";
import SetupPage from "./SetupPage";

type Picture = {
  shape: ReturnType<typeof botShape>;
  colour: ReturnType<typeof botColour>;
  value: number;
};

function page(onBot: (name: string, picture: Picture) => void) {
  return render(() => (
    <SetupPage
      account={{ id: "u1", name: "Ada", is_admin: true } as unknown as Account}
      providers={[{ id: "p1", base_url: "https://example.test/v1" } as unknown as Provider]}
      models={[{ id: "m1", provider: "p1", name: "Atlas", is_default: true } as unknown as Model]}
      vendors={[] as CatalogVendor[]}
      bots={[]}
      busy={false}
      error={null}
      readFailed={false}
      onRetryWorkspace={() => {}}
      onConnectVendor={async () => true}
      onProvider={async () => true}
      onBot={onBot}
    />
  ));
}

afterEach(cleanup);

beforeEach(() => {
  vi.spyOn(Math, "random").mockReturnValue(0.01);
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("the first Bot", () => {
  it("keeps the roll while choosing a colour and renaming", () => {
    const calls: { name: string; picture: Picture }[] = [];
    const view = page((name, picture) => calls.push({ name, picture }));
    const blue = view.container.querySelector<HTMLButtonElement>('button[aria-label="Blue"]');
    if (!blue) throw new Error("the first Bot form has no Blue swatch");
    const input = view.container.querySelector<HTMLInputElement>('[name="bot_name"]');
    const form = view.container.querySelector("form");
    if (!input || !form) throw new Error("the first Bot form did not render");
    fireEvent.click(blue);
    flush();
    fireEvent.input(input, { target: { value: "Nova" } });
    flush();
    fireEvent.submit(form);
    expect(calls[0]?.picture).toEqual({ shape: botShape("Nova"), colour: "blue", value: 1 });
    expect(view.container.querySelectorAll(".create-bot__colour")).toHaveLength(11);
  });

  it("rolls a d20, rerolls, and sends the rerolled result with the name", async () => {
    const calls: { name: string; picture: Picture }[] = [];
    const view = page((name, picture) => calls.push({ name, picture }));
    const input = view.container.querySelector<HTMLInputElement>('[name="bot_name"]');
    if (!input) throw new Error("the first Bot form did not render");
    expect(
      view.container.querySelector("svg[data-die-value]")?.getAttribute("data-die-value"),
    ).toBe("1");

    vi.spyOn(Math, "random").mockReturnValue(0.999);
    const again = Array.from(view.container.querySelectorAll<HTMLButtonElement>("button")).find(
      (button) => button.textContent?.trim() === "Roll again",
    );
    if (!again) throw new Error("the reroll action did not render");
    fireEvent.click(again);
    flush();
    await waitFor(() =>
      expect(
        view.container.querySelector("svg[data-die-value]")?.getAttribute("data-die-value"),
      ).toBe("20"),
    );

    fireEvent.input(input, { target: { value: "Nova" } });
    flush();
    const form = view.container.querySelector("form");
    if (!form) throw new Error("the first Bot form did not render");
    fireEvent.submit(form);
    expect(calls).toEqual([
      {
        name: "Nova",
        picture: { shape: botShape("Nova"), colour: botColour("Nova"), value: 20 },
      },
    ]);
  });
});
