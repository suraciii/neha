import { describe, expect, it, vi } from "vitest";
import type { Commands, McpToolsResult, SkillDetail } from "@/shared/api";
import { createCapabilities } from "./capabilities";

function harness(command: ReturnType<typeof vi.fn>) {
  return createCapabilities({ command } as unknown as Commands);
}

const detail: SkillDetail = {
  skill: "k1",
  library: "space",
  bot: null,
  name: "Notes",
  description: "Keeps notes.",
  body: "Write a note.",
  scripts: [],
  references: [],
  assets: [],
  by: "u1",
  plugin: null,
  truncated: false,
};

describe("capability reads", () => {
  it("refreshes tool reads on every open, including after a ready answer", async () => {
    const command = vi
      .fn()
      .mockResolvedValueOnce({
        server: "s1",
        connected: false,
        tools: [],
        reason: "unreachable",
      } satisfies McpToolsResult)
      .mockResolvedValueOnce({
        server: "s1",
        connected: false,
        tools: [],
        reason: "failed",
      } satisfies McpToolsResult)
      .mockResolvedValueOnce({
        server: "s1",
        connected: true,
        tools: [],
      } satisfies McpToolsResult);
    const capabilities = harness(command);

    await capabilities.loadServerTools("s1");
    expect(capabilities.serverTools().s1?.status).toBe("error");
    await capabilities.loadServerTools("s1");
    expect(capabilities.serverTools().s1?.status).toBe("error");
    await capabilities.loadServerTools("s1");
    expect(capabilities.serverTools().s1?.status).toBe("ready");
    await capabilities.loadServerTools("s1");

    expect(command).toHaveBeenCalledTimes(4);
  });

  it("allows network and Skill detail failures to be retried", async () => {
    const tools = vi
      .fn()
      .mockRejectedValueOnce(new TypeError("offline"))
      .mockResolvedValueOnce({ server: "s1", connected: true, tools: [] } satisfies McpToolsResult);
    const toolCapabilities = harness(tools);
    await toolCapabilities.loadServerTools("s1");
    expect(toolCapabilities.serverTools().s1?.status).toBe("error");
    await toolCapabilities.loadServerTools("s1");
    expect(toolCapabilities.serverTools().s1?.status).toBe("ready");
    expect(tools).toHaveBeenCalledTimes(2);

    const skills = vi
      .fn()
      .mockRejectedValueOnce(new Error("too large"))
      .mockResolvedValueOnce(detail);
    const skillCapabilities = harness(skills);
    await skillCapabilities.loadSkillDetail("k1");
    expect(skillCapabilities.skillDetails().k1?.status).toBe("error");
    await skillCapabilities.loadSkillDetail("k1");
    expect(skillCapabilities.skillDetails().k1?.status).toBe("ready");
    expect(skills).toHaveBeenCalledTimes(2);
  });
});
