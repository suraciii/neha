import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";

import type { ApprovalMode } from "@/shared/api";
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

describe("PreferencesSection", () => {
  it("puts the confirmed mode back when an approval change is refused", async () => {
    const onApprovalMode = vi.fn(async () => false);
    const section = renderSection(onApprovalMode);

    const standard = section.getByRole("radio", { name: /Standard/ }) as HTMLInputElement;
    const minimal = section.getByRole("radio", { name: /Minimal prompts/ }) as HTMLInputElement;
    expect(standard.checked).toBe(false);
    expect(minimal.checked).toBe(true);

    fireEvent.change(standard, { target: { checked: true } });
    await waitFor(() => expect(onApprovalMode).toHaveBeenCalledWith("standard"));
    await waitFor(() => expect(standard.checked).toBe(false));
    expect(minimal.checked).toBe(true);
  });

  it("shows the review-model hint only when Auto is selected and unavailable", () => {
    const unavailable = renderSection(async () => true, "auto", false);
    expect(unavailable.getByText(/no active review model configured yet/)).toBeTruthy();
    unavailable.unmount();

    const available = renderSection(async () => true, "auto", true);
    expect(available.queryByText(/no active review model configured yet/)).toBeNull();
    available.unmount();

    const standard = renderSection(async () => true, "standard", false);
    expect(standard.queryByText(/no active review model configured yet/)).toBeNull();
  });
});
