import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";

import type { ApprovalMode } from "@/shared/api";
import PreferencesSection from "./PreferencesSection";

function renderSection(onApprovalMode: (mode: ApprovalMode) => Promise<boolean>) {
  return render(() => (
    <PreferencesSection
      shown
      inFlightMode="steer"
      approvalMode="never_ask"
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
});
