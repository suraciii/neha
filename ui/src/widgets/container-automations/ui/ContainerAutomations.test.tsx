import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { AutomationView, Commands } from "@/shared/api";
import ContainerAutomations from "./ContainerAutomations";

function work(overrides: Partial<AutomationView> = {}): AutomationView {
  return {
    work: "01941234-0000-7000-8000-000000000001",
    bot: "01941234-0000-7000-8000-000000000002",
    conversation: "01941234-0000-7000-8000-000000000010",
    creator: "01941234-0000-7000-8000-000000000003",
    name: "Main branch audit",
    trigger: { kind: "schedule", every_seconds: 10800 },
    prompt: "Check origin/main",
    time_zone: "Asia/Shanghai",
    paused: false,
    done: false,
    failures: 0,
    next_due: "2026-12-31T14:00:00Z",
    seq: "1",
    can_manage: true,
    webhook_secret_configured: false,
    webhook_queued_count: 0,
    ...overrides,
  };
}

describe("ContainerAutomations", () => {
  it("renders nothing when the container has no Automations", async () => {
    const commands = {
      command: vi.fn().mockResolvedValue([work({ conversation: "other-container" })]),
    } as unknown as Commands;

    const view = render(() => (
      <ContainerAutomations
        containerId="01941234-0000-7000-8000-000000000010"
        commands={commands}
      />
    ));

    await waitFor(() => expect(commands.command).toHaveBeenCalledWith("automation_list", {}));
    expect(view.queryByRole("region", { name: /Automations|自动化/ })).toBeNull();
  });

  it("lists matching Automations and navigates to Automations management", async () => {
    const onManage = vi.fn();
    const commands = {
      command: vi.fn().mockResolvedValue([
        work(),
        work({
          work: "01941234-0000-7000-8000-000000000099",
          conversation: "other-container",
          name: "Unrelated task",
        }),
      ]),
    } as unknown as Commands;

    const view = render(() => (
      <ContainerAutomations
        containerId="01941234-0000-7000-8000-000000000010"
        commands={commands}
        onManage={onManage}
      />
    ));

    const item = await view.findByText("Main branch audit");
    expect(item).toBeTruthy();
    expect(view.queryByText("Unrelated task")).toBeNull();

    const manage = view.getByRole("button", { name: /Manage in Automations|在自动化中管理/ });
    fireEvent.click(manage);
    expect(onManage).toHaveBeenCalledTimes(1);
  });

  it("clears previous rows on container switch and ignores stale responses", async () => {
    let resolveFirst!: (value: AutomationView[]) => void;
    let resolveSecond!: (value: AutomationView[]) => void;
    const firstPromise = new Promise<AutomationView[]>((resolve) => {
      resolveFirst = resolve;
    });
    const secondPromise = new Promise<AutomationView[]>((resolve) => {
      resolveSecond = resolve;
    });
    const command = vi.fn().mockReturnValueOnce(firstPromise).mockReturnValueOnce(secondPromise);
    const commands = { command } as unknown as Commands;
    const [containerId, setContainerId] = createSignal("container-a");

    const view = render(() => (
      <ContainerAutomations containerId={containerId()} commands={commands} />
    ));

    setContainerId("container-b");
    resolveSecond([work({ conversation: "container-b", name: "Container B task" })]);
    expect(await view.findByText("Container B task")).toBeTruthy();

    resolveFirst([work({ conversation: "container-a", name: "Container A stale" })]);
    await Promise.resolve();
    expect(view.queryByText("Container A stale")).toBeNull();
    expect(view.getByText("Container B task")).toBeTruthy();
  });
});
