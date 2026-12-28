import { fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import AdminCatalogScaleCard from "./AdminCatalogScaleCard";

afterEach(() => setLocale("en-US"));

describe("AdminCatalogScaleCard", () => {
  it("selects the ¥1 ≈ 100 credits (720) preset, previews converted rates, and submits with opt-in resync", async () => {
    const onSave = vi.fn().mockResolvedValue(true);
    const { container, getByRole, getByText } = render(() => (
      <AdminCatalogScaleCard scale={1_000} hasModels busy={false} onSave={onSave} />
    ));

    // Initial preview reflects default 1,000 credits / $1.
    expect(container.textContent).toContain("3,000 / 15,000 credits");

    // Clicking the RMB preset updates the input and live preview without saving yet.
    flush(() => fireEvent.click(getByText("720 (~¥1 = 100 credits)")));
    expect(onSave).not.toHaveBeenCalled();
    expect(container.textContent).toContain("2,160 / 10,800 credits");

    const resyncCheckbox = container.querySelector(
      'input[name="catalog_credits_resync_existing"]',
    ) as HTMLInputElement;
    expect(resyncCheckbox).not.toBeNull();
    expect(resyncCheckbox.checked).toBe(false);
    flush(() => fireEvent.click(resyncCheckbox));

    flush(() => fireEvent.click(getByRole("button", { name: "Save" })));
    await vi.waitFor(() => {
      expect(onSave).toHaveBeenCalledWith(720, true);
    });
  });

  it("rejects invalid non-integer or out-of-range scales and renders clean Chinese copy", async () => {
    flush(() => setLocale("zh-CN"));
    const onSave = vi.fn().mockResolvedValue(true);
    const { container, getByRole } = render(() => (
      <AdminCatalogScaleCard scale={720} hasModels={false} busy={false} onSave={onSave} />
    ));

    expect(container.textContent).toContain("目录价格换算基准");
    expect(container.textContent).toContain("约 ¥1 = 100 积分（720）");
    expect(container.querySelector('input[name="catalog_credits_resync_existing"]')).toBeNull();

    const input = container.querySelector(
      'input[name="catalog_credits_per_usd"]',
    ) as HTMLInputElement;
    flush(() => fireEvent.input(input, { target: { value: "0" } }));
    flush(() => fireEvent.click(getByRole("button", { name: "保存" })));
    expect(onSave).not.toHaveBeenCalled();
    expect(container.textContent).toContain("请输入 1 到 100,000 之间的整数积分数。");
  });
});
