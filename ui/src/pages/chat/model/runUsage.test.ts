import { describe, expect, it, vi } from "vitest";
import type { Commands, Usage } from "@/shared/api";
import { ProtocolError } from "@/shared/lib/errors";
import { usageOf } from "@/test/fakeSpace";
import { createRuntimeEpochs } from "./runtimeEpochs";
import { createRunUsage } from "./runUsage";

type CommandMock = (
  name: string,
  args?: unknown,
  timeoutMs?: number,
  commandId?: string,
  options?: unknown,
) => Promise<unknown>;

function harness(command: CommandMock) {
  const epochs = createRuntimeEpochs();
  const adoptUsage = vi.fn<(run: string, usage: Usage | null) => void>();
  const commandMock = vi.fn(command);
  const commands = { command: commandMock } as unknown as Commands;
  const runUsage = createRunUsage({ commands, epochs, adoptUsage });
  return { adoptUsage, commandMock, epochs, runUsage };
}

async function settle(): Promise<void> {
  for (let turn = 0; turn < 8; turn += 1) await Promise.resolve();
}

describe("createRunUsage", () => {
  const total = usageOf({ uncached_input: 10, output: 12, reasoning: 3 });

  it("reads a Run's usage through the lightweight command", async () => {
    const { adoptUsage, commandMock, runUsage } = harness(async (name) => {
      expect(name).toBe("run_usage");
      return { run: "r1", usage: total, usage_seq: "7" };
    });

    runUsage.queueRunUsage("r1");
    await settle();

    expect(commandMock).toHaveBeenCalledWith("run_usage", { run: "r1" }, 10_000, undefined, {
      certainOnFrameError: true,
    });
    expect(adoptUsage).toHaveBeenCalledWith("r1", total);
    expect(runUsage.acceptedUsage("r1")).toEqual(total);
  });

  it("falls back to run_show when an older Space refuses the command frame", async () => {
    const { adoptUsage, commandMock, runUsage } = harness(async (name) => {
      if (name === "run_usage") {
        throw new ProtocolError("protocol", "the frame is not valid JSON");
      }
      expect(name).toBe("run_show");
      return { usage: total, usage_seq: "8" };
    });

    runUsage.queueRunUsage("r1");
    await settle();

    expect(commandMock).toHaveBeenNthCalledWith(1, "run_usage", { run: "r1" }, 10_000, undefined, {
      certainOnFrameError: true,
    });
    expect(commandMock).toHaveBeenNthCalledWith(2, "run_show", { run: "r1" }, 10_000);
    expect(adoptUsage).toHaveBeenCalledWith("r1", total);
  });

  it("keeps using run_show after the Space refused run_usage once", async () => {
    const { commandMock, runUsage } = harness(async (name) => {
      if (name === "run_usage") {
        throw new ProtocolError("protocol", "the frame is not valid JSON");
      }
      return { usage: total, usage_seq: "9" };
    });

    runUsage.queueRunUsage("r1");
    await settle();
    runUsage.queueRunUsage("r1");
    await settle();

    expect(commandMock.mock.calls.map(([name]) => name)).toEqual([
      "run_usage",
      "run_show",
      "run_show",
    ]);
  });

  it("does not fall back when the Space answers with a normal error", async () => {
    const { adoptUsage, commandMock, runUsage } = harness(async (name) => {
      if (name === "run_usage") throw new ProtocolError("not_found", "no such run");
      throw new Error(`unexpected fallback to ${name}`);
    });

    runUsage.queueRunUsage("r1");
    await settle();

    expect(commandMock).toHaveBeenCalledTimes(1);
    expect(adoptUsage).not.toHaveBeenCalled();
  });
});
