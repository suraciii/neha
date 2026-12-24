import { cleanup, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { DigestCardView } from "@/pages/chat/model/surface";
import type { ComputerUpdateNotice } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import DigestCard from "./DigestCard";

function makeDigest(computerUpdates: ComputerUpdateNotice[], collapsed = false): DigestCardView {
  return {
    fingerprint: "fp-1",
    summary: "Summary text.",
    source: "fallback",
    waiting: 0,
    unreadOutcomes: 0,
    backlog: 2,
    collapsed,
    trigger: "away",
    computerUpdates,
    attention: {
      counts: { waiting: 0, retryable: 0, progress: 0, done: 0 },
      waiting: [],
      retryable: [],
      progress: [],
      done: [],
    },
  };
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("DigestCard blocking update notices", () => {
  it("shows Space update copy for space_outdated without blaming the computer", () => {
    const digest = makeDigest([{ computer_id: "c1", name: "Desk Mac", status: "space_outdated" }]);
    const view = render(() => (
      <DigestCard
        digest={digest}
        onToggle={() => {}}
        onDismiss={() => {}}
        onOpenSheet={() => {}}
        onOpenPage={() => {}}
      />
    ));
    flush();
    expect(view.container.querySelector('[data-digest-group="computers"]')?.textContent).toBe(
      "Space needs an update",
    );
    expect(view.container.textContent).not.toContain("computer needs an update");

    flush(() => setLocale("zh-CN"));
    expect(view.container.querySelector('[data-digest-group="computers"]')?.textContent).toBe(
      "Space 需要更新",
    );
  });

  it("shows combined copy when both space_outdated and update_required block connection", () => {
    const digest = makeDigest(
      [
        { computer_id: "c1", name: "Desk Mac", status: "space_outdated" },
        { computer_id: "c2", name: "Lab PC", status: "update_required" },
      ],
      true,
    );
    const view = render(() => (
      <DigestCard
        digest={digest}
        onToggle={() => {}}
        onDismiss={() => {}}
        onOpenSheet={() => {}}
        onOpenPage={() => {}}
      />
    ));
    flush();
    expect(view.container.querySelector(".digest-card__count")?.textContent).toBe(
      "Space and computer updates needed",
    );

    flush(() => setLocale("zh-CN"));
    expect(view.container.querySelector(".digest-card__count")?.textContent).toBe(
      "Space 与电脑需要更新",
    );
  });
});
