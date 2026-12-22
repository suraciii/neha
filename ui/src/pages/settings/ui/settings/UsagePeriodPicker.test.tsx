// The Usage period picker marks calendar-bound choices as UTC through the
// locale's own pattern, while rolling windows carry no UTC marker.
import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import UsagePeriodPicker from "./UsagePeriodPicker";

function renderPicker(period: "today" | "month" = "today") {
  const onPeriod = vi.fn(async () => {});
  const view = render(() => (
    <UsagePeriodPicker period={period} disabled={false} onPeriod={onPeriod} />
  ));
  const options = () =>
    Array.from(view.container.querySelectorAll<HTMLOptionElement>("option")).map(
      (option) => option.textContent ?? "",
    );
  return { ...view, onPeriod, options };
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("UsagePeriodPicker", () => {
  it("marks only calendar-bound periods as UTC in English", () => {
    const view = renderPicker();
    expect(view.options()).toEqual([
      "Today (UTC)",
      "Last 7 days",
      "This month (UTC)",
      "Last 30 days",
      "All time",
    ]);
  });

  it("marks only calendar-bound periods as UTC in Chinese", () => {
    flush(() => setLocale("zh-CN"));
    const view = renderPicker();
    expect(view.options()).toEqual([
      "今天（UTC）",
      "近 7 天",
      "本月（UTC）",
      "近 30 天",
      "全部时间",
    ]);
  });

  it("reports the chosen period", () => {
    const view = renderPicker();
    const select = view.container.querySelector("select") as HTMLSelectElement;
    flush(() => fireEvent.change(select, { target: { value: "days7" } }));
    expect(view.onPeriod).toHaveBeenCalledWith("days7");
  });
});
