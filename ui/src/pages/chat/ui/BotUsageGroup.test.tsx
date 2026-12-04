import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { setLocale } from "@/shared/i18n";
import { usageOf } from "@/test/fakeSpace";
import BotUsageGroup from "./BotUsageGroup";

beforeEach(() => setLocale("en-US"));
afterEach(cleanup);

describe("BotUsageGroup", () => {
  it("folds a Usage group again when its counters return to zero", async () => {
    const [usage, setUsage] = createSignal(usageOf());
    const view = render(() => (
      <BotUsageGroup group={{ key: "total", label: "bot.activity.usage.total" }} usage={usage()} />
    ));
    const summary = view.getByRole("button", { name: /All retained Runs\s*0 tokens/ });
    flush(() => fireEvent.click(summary));
    expect(view.container.querySelectorAll(".usage-counts__row")).toHaveLength(5);

    setUsage(usageOf({ output: 1 }));
    await waitFor(() =>
      expect(view.queryByRole("button", { name: /All retained Runs\s*0 tokens/ })).toBeNull(),
    );

    setUsage(usageOf());
    await waitFor(() => {
      const folded = view.getByRole("button", { name: /All retained Runs\s*0 tokens/ });
      expect(folded.getAttribute("aria-expanded")).toBe("false");
      expect(view.container.querySelector(".usage-counts")).toBeNull();
    });
  });
});
