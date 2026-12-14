import { render } from "@solidjs/testing-library";
import { describe, expect, it } from "vitest";
import type { Computer, RunActivity } from "@/shared/api";
import ActivityCard from "./ActivityCard";

function activity(error: string | null, actions: RunActivity["actions"] = []): RunActivity {
  return {
    run: "r1",
    bot: "b1",
    step: 1,
    actions,
    plan: [],
    files: [],
    error,
    usage: null,
  };
}

function action(error: string, computer?: string | null): RunActivity["actions"][number] {
  return {
    step: 1,
    action: "act1",
    tool: "shell",
    status: "failed",
    error,
    image: null,
    ...(computer === undefined ? {} : { computer }),
  } as RunActivity["actions"][number];
}

function renderCard(
  activityValue: RunActivity,
  options: { thisComputerOffline?: boolean; thisComputerId?: string; homeId?: string } = {},
) {
  const view = render(() => (
    <ActivityCard
      activity={activityValue}
      homeComputerView={{ id: options.homeId ?? "p1" } as Computer}
      botName="Scout"
      files={{}}
      failed={true}
      stopped={false}
      thisComputerOffline={options.thisComputerOffline ?? true}
      thisComputerId={options.thisComputerId ?? "p1"}
    />
  ));
  return view.container.querySelector(".activity__reason")?.textContent ?? null;
}

const OFFLINE = "Studio Laptop is offline, so nothing can run there now";

describe("ActivityCard offline reason", () => {
  it("names this computer's offline refusal in the reader's language", () => {
    expect(renderCard(activity(OFFLINE))).toBe("Why it failed: This computer is offline.");
  });

  it("leaves another failure and another Computer's offline sentence alone", () => {
    expect(renderCard(activity("the shell exited with code 1"))).toBe(
      "Why it failed: the shell exited with code 1",
    );
    expect(renderCard(activity(null, [action(OFFLINE, "p2")]))).toBe(`Why it failed: ${OFFLINE}`);
  });

  it("localizes an offline failure whose action names this machine or its Home", () => {
    expect(renderCard(activity(null, [action(OFFLINE, "p1")]))).toBe(
      "Why it failed: This computer is offline.",
    );
    expect(renderCard(activity(null, [action(OFFLINE)]))).toBe(
      "Why it failed: This computer is offline.",
    );
  });
});
