import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Group, ThreadSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import GroupThreads from "./GroupThreads";

const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Launch",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "user", id: "u2" } }],
  status: "idle",
  active_runs: [],
};

function summary(
  id: string,
  preview: string,
  participant: string,
  status: ThreadSummary["status"],
): ThreadSummary {
  return {
    thread: {
      id,
      chat: "g1",
      author: { kind: "user", id: participant },
      preview,
      created: "2026-01-01T09:00:00.000Z",
      created_seq: id,
      reply_count: 1,
      participants: [{ kind: "user", id: participant }],
      last_activity: "2026-01-01T09:05:00.000Z",
      last_activity_seq: id,
    },
    status,
  };
}

afterEach(() => {
  cleanup();
  setLocale("en-US");
});

describe("Group Thread directory", () => {
  const threads = [
    summary("t1", "Mine and waiting", "u1", "waiting"),
    summary("t2", "Someone else's", "u2", "working"),
    summary("t3", "Draft Thread", "u2", "idle"),
  ];

  function directory() {
    return render(() => (
      <GroupThreads
        group={group}
        users={[]}
        bots={[]}
        threads={threads}
        loaded
        loading={false}
        error={null}
        onRetry={() => {}}
        onOpen={() => {}}
        onBack={() => {}}
        accountId="u1"
        drafts={{ t3: "Unsent reply" }}
      />
    ));
  }

  it("narrows the directory by participant, waiting state, or an unsent draft", () => {
    const view = directory();
    const rows = () => [...view.container.querySelectorAll(".group-threads__row")];
    expect(rows()).toHaveLength(3);
    const chip = (name: string) =>
      [
        ...view.container.querySelectorAll<HTMLButtonElement>(".group-threads__filters button"),
      ].find((button) => button.textContent?.includes(name));
    flush(() => fireEvent.click(chip("Mine")!));
    expect(rows().map((row) => row.textContent)).toEqual([
      expect.stringContaining("Mine and waiting"),
    ]);
    flush(() => fireEvent.click(chip("Waiting")!));
    expect(rows().map((row) => row.textContent)).toEqual([
      expect.stringContaining("Mine and waiting"),
    ]);
    flush(() => fireEvent.click(chip("Drafts")!));
    expect(rows().map((row) => row.textContent)).toEqual([expect.stringContaining("Draft Thread")]);
    flush(() => fireEvent.click(chip("All")!));
    expect(rows()).toHaveLength(3);
  });

  it("keeps a failed read separate from an empty filtered directory", () => {
    const view = render(() => (
      <GroupThreads
        group={group}
        users={[]}
        bots={[]}
        threads={[]}
        loaded={false}
        loading
        error="The Space cannot complete this request."
        onRetry={() => {}}
        onOpen={() => {}}
        accountId="u1"
      />
    ));
    expect(view.container.textContent).toContain("The Space cannot complete this request.");
    expect(view.container.textContent).not.toContain("No Threads yet.");
    expect(view.container.querySelector(".group-threads__filters")).toBeNull();
  });

  it("returns to chat from the directory header", () => {
    const onBack = vi.fn();
    const view = render(() => (
      <GroupThreads
        group={group}
        users={[]}
        bots={[]}
        threads={threads}
        loaded
        loading={false}
        error={null}
        onRetry={() => {}}
        onOpen={() => {}}
        onBack={onBack}
      />
    ));
    fireEvent.click(view.container.querySelector<HTMLButtonElement>(".group-threads__back")!);
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it("shows Task state badges and explicit titles for tracked Threads while omitting canceled Tasks", () => {
    const view = render(() => (
      <GroupThreads
        group={group}
        users={[]}
        bots={[]}
        threads={threads}
        tasks={[
          {
            task: "tk1",
            group: "g1",
            root_message: "t1",
            thread: "t1",
            title: "Ship login polish",
            owner: "u1",
            assignee: "b1",
            tags: [],
            needs: [],
            state: "draft",
            active_run: null,
            claimed_by: null,
            created: "2026-01-01T00:00:00Z",
            changed_seq: "2",
          },
          {
            task: "tk2",
            group: "g1",
            root_message: "t2",
            thread: "t2",
            title: "Dropped idea",
            owner: "u1",
            assignee: null,
            tags: [],
            needs: [],
            state: "canceled",
            active_run: null,
            claimed_by: null,
            created: "2026-01-01T00:00:00Z",
            changed_seq: "3",
          },
        ]}
        loaded
        loading={false}
        error={null}
        onRetry={() => {}}
        onOpen={() => {}}
      />
    ));
    const buttons = [...view.container.querySelectorAll<HTMLButtonElement>("ul button")];
    expect(buttons[0]?.textContent).toContain("Ship login polish");
    expect(buttons[0]?.textContent).toContain("Draft");
    expect(buttons[1]?.textContent).toContain("Someone else's");
    expect(buttons[1]?.textContent).not.toContain("Dropped idea");
    expect(buttons[1]?.textContent).not.toContain("Canceled");
  });
});
