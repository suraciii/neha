import { describe, expect, it } from "vitest";
import type { Computer, ComputerUpdateProgress } from "@/shared/api";
import {
  computerUpdateHandedOff,
  computerUpdateOutcomeOf,
  computerUpdateProgressText,
} from "./updateState";

type UpdateView = Pick<Computer, "update_status" | "update_capability" | "update_progress">;

function desktopUpdate(
  status: NonNullable<Computer["update_status"]>,
  progress: ComputerUpdateProgress,
): UpdateView {
  return {
    update_status: status,
    update_capability: { kind: "desktop_app" },
    update_progress: progress,
  };
}

describe("desktop update outcomes", () => {
  it("keeps remote-install stages in flight instead of reporting a handoff", () => {
    for (const stage of ["downloading", "verifying", "waiting_for_idle", "restarting"] as const) {
      const view = desktopUpdate("updating", {
        stage,
        progress_pct: stage === "downloading" ? 42 : null,
      });
      expect(computerUpdateHandedOff(view), stage).toBe(false);
      expect(computerUpdateOutcomeOf(view), stage).toBeNull();
    }
  });

  it("reports a legacy Desktop shell that stopped at installing as handed off", () => {
    const legacy = desktopUpdate("update_available", {
      stage: "installing",
      message: "handed off to Desktop",
    });
    expect(computerUpdateHandedOff(legacy)).toBe(true);
    expect(computerUpdateOutcomeOf(legacy)).toBe("handed_off");
  });

  it("keeps an in-flight installing stage and terminal stages out of handed off", () => {
    const active = desktopUpdate("updating", { stage: "installing" });
    expect(computerUpdateHandedOff(active)).toBe(false);
    expect(computerUpdateOutcomeOf(active)).toBeNull();

    expect(
      computerUpdateOutcomeOf(desktopUpdate("updating", { stage: "failed", message: "disk full" })),
    ).toBe("failed");
    expect(computerUpdateOutcomeOf(desktopUpdate("updating", { stage: "rolled_back" }))).toBe(
      "rolled_back",
    );
    expect(computerUpdateOutcomeOf(desktopUpdate("up_to_date", { stage: "succeeded" }))).toBe(
      "succeeded",
    );
  });

  it("shows live Desktop progress with its reported percentage", () => {
    expect(computerUpdateProgressText({ stage: "downloading", progress_pct: 42 })).toBe(
      "Downloading the update. 42%",
    );
    expect(computerUpdateProgressText({ stage: "waiting_for_idle" })).toBe(
      "Waiting for the work running on this computer to finish.",
    );
    expect(computerUpdateProgressText({ stage: "restarting" })).toBe(
      "Restarting Neha on this computer.",
    );
  });
});
