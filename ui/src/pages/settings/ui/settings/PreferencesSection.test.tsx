import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ApprovalMode } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import PreferencesSection from "./PreferencesSection";

function renderSection(
  onApprovalMode: (mode: ApprovalMode) => Promise<boolean>,
  approvalMode: ApprovalMode = "never_ask",
  autoReviewAvailable: boolean | null = null,
) {
  return render(() => (
    <PreferencesSection
      shown
      inFlightMode="steer"
      approvalMode={approvalMode}
      autoReviewAvailable={autoReviewAvailable}
      busy={false}
      onInFlightMode={async () => true}
      onApprovalMode={onApprovalMode}
      onNote={() => {}}
    />
  ));
}

function choose(view: ReturnType<typeof renderSection>, label: string | RegExp) {
  flush(() => fireEvent.click(view.getByRole("button", { name: label })));
}

afterEach(() => {
  setLocale("en-US");
});

describe("PreferencesSection", () => {
  it("folds each synced choice to the confirmed value", () => {
    const view = renderSection(async () => true, "standard");

    // The consequences are visible before the options: the row states the
    // current value and what it means, and no radio is on the page yet.
    const sending = view.getByRole("button", { name: /While a Bot is working/ });
    expect(sending.getAttribute("aria-expanded")).toBe("false");
    expect(sending.textContent).toContain("Join the current work");
    expect(sending.textContent).not.toContain("Joins the Run that is already working.");
    const approvals = view.getByRole("button", { name: /Approvals/ });
    expect(approvals.getAttribute("aria-expanded")).toBe("false");
    expect(approvals.textContent).toContain("Standard");
    expect(approvals.textContent).toContain("External writes and this machine ask first.");
    expect(view.queryByRole("radio")).toBeNull();

    choose(view, /While a Bot is working/);
    expect(sending.getAttribute("aria-expanded")).toBe("true");
    expect(view.getAllByRole("radio")).toHaveLength(2);
  });

  it("puts the confirmed mode back when an approval change is refused", async () => {
    const onApprovalMode = vi.fn(async () => false);
    const section = renderSection(onApprovalMode);
    choose(section, /Approvals/);

    const standard = section.getByRole("radio", { name: /Standard/ }) as HTMLInputElement;
    const minimal = section.getByRole("radio", { name: /Minimal prompts/ }) as HTMLInputElement;
    expect(standard.checked).toBe(false);
    expect(minimal.checked).toBe(true);

    fireEvent.change(standard, { target: { checked: true } });
    await waitFor(() => expect(onApprovalMode).toHaveBeenCalledWith("standard"));
    await waitFor(() => expect(standard.checked).toBe(false));
    expect(minimal.checked).toBe(true);
  });

  it("names what Auto review does instead when the Space has no review model", () => {
    const unavailable = renderSection(async () => true, "standard", false);
    choose(unavailable, /Approvals/);
    expect(
      unavailable.getByRole("radio", { name: /Auto review/ }).closest("label")?.textContent,
    ).toContain("no active review model configured yet; standard rules apply for now");
    unavailable.unmount();

    const available = renderSection(async () => true, "standard", true);
    choose(available, /Approvals/);
    expect(
      available.getByRole("radio", { name: /Auto review/ }).closest("label")?.textContent,
    ).toContain("The Space's review model judges a routine external write");
    expect(available.queryByText(/no active review model configured yet/)).toBeNull();
    available.unmount();

    // Selecting Auto when it cannot run keeps the fallback in the folded row.
    const selected = renderSection(async () => true, "auto", false);
    expect(selected.getByRole("button", { name: /Approvals/ }).textContent).toContain(
      "standard rules apply for now",
    );
  });
});
