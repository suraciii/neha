// The package contents that are read only while their detail surface is open.
// The package and Added lists keep summaries; this model owns the slower tool
// and Skill reads, their request generations, and their failure states.
import { createSignal, untrack } from "solid-js";
import type {
  Commands,
  McpToolsResult,
  SkillDetail,
  SkillUpdateInput,
  SkillUpdateSummary,
} from "@/shared/api";
import { messageFor } from "@/shared/lib/errors";

const MCP_TOOLS_TIMEOUT_MS = 15_000;

export interface ServerToolsRead {
  status: "loading" | "ready" | "error";
  result: McpToolsResult | null;
  error: string | null;
}

export interface SkillDetailRead {
  status: "loading" | "ready" | "error";
  detail: SkillDetail | null;
  error: string | null;
}

export interface SkillUpdateRead {
  error: string | null;
}

export function createCapabilities(commands: Commands) {
  const [serverTools, setServerTools] = createSignal<Record<string, ServerToolsRead>>({});
  const [skillDetails, setSkillDetails] = createSignal<Record<string, SkillDetailRead>>({});
  const [skillUpdates, setSkillUpdates] = createSignal<Record<string, SkillUpdateRead>>({});
  const toolRequests = new Map<string, number>();
  const skillRequests = new Map<string, number>();
  let generation = 0;

  async function loadServerTools(server: string, _refresh = false): Promise<void> {
    const held = untrack(serverTools)[server];
    const request = (toolRequests.get(server) ?? 0) + 1;
    const readGeneration = generation;
    toolRequests.set(server, request);
    setServerTools((known) => ({
      ...known,
      [server]: { status: "loading", result: held?.result ?? null, error: null },
    }));
    try {
      const result = await commands.command<McpToolsResult>(
        "mcp_tools",
        { server },
        MCP_TOOLS_TIMEOUT_MS,
      );
      if (readGeneration !== generation || toolRequests.get(server) !== request) return;
      const failed =
        !result.connected && (result.reason === "unreachable" || result.reason === "failed");
      setServerTools((known) => ({
        ...known,
        [server]: { status: failed ? "error" : "ready", result, error: null },
      }));
    } catch (reason) {
      if (readGeneration !== generation || toolRequests.get(server) !== request) return;
      setServerTools((known) => ({
        ...known,
        [server]: { status: "error", result: null, error: messageFor(reason) },
      }));
    }
  }

  // A bounded Skill detail may omit script bodies. Reading one script returns
  // the same SkillDetail shape with only that script and its verified content.
  async function loadSkillScript(skill: string, script: string): Promise<string> {
    const detail = await commands.command<SkillDetail>("skill_detail", { skill, script });
    const shown = detail.scripts.find((candidate) => candidate.name === script);
    if (shown?.content === undefined) throw new Error("the script content was not returned");
    return shown.content;
  }

  async function loadSkillDetail(skill: string, refresh = false): Promise<void> {
    const held = untrack(skillDetails)[skill];
    if (!refresh && (held?.status === "loading" || held?.status === "ready")) return;
    const request = (skillRequests.get(skill) ?? 0) + 1;
    const readGeneration = generation;
    skillRequests.set(skill, request);
    setSkillDetails((known) => ({
      ...known,
      [skill]: { status: "loading", detail: held?.detail ?? null, error: null },
    }));
    try {
      const detail = await commands.command<SkillDetail>("skill_detail", { skill });
      if (readGeneration !== generation || skillRequests.get(skill) !== request) return;
      setSkillDetails((known) => ({
        ...known,
        [skill]: { status: "ready", detail, error: null },
      }));
    } catch (reason) {
      if (readGeneration !== generation || skillRequests.get(skill) !== request) return;
      setSkillDetails((known) => ({
        ...known,
        [skill]: { status: "error", detail: null, error: messageFor(reason) },
      }));
    }
  }

  async function updateSkill(input: SkillUpdateInput): Promise<SkillUpdateSummary | null> {
    setSkillUpdates((known) => ({ ...known, [input.skill]: { error: null } }));
    try {
      return await commands.command<SkillUpdateSummary>("skill_update", input);
    } catch (reason) {
      setSkillUpdates((known) => ({ ...known, [input.skill]: { error: messageFor(reason) } }));
      return null;
    }
  }

  function invalidateSkill(skill: string): void {
    skillRequests.set(skill, (skillRequests.get(skill) ?? 0) + 1);
    setSkillDetails((known) => {
      const next = { ...known };
      delete next[skill];
      return next;
    });
  }

  function invalidate(): void {
    generation += 1;
    toolRequests.clear();
    skillRequests.clear();
    setServerTools({});
    setSkillDetails({});
  }

  return {
    serverTools,
    skillDetails,
    skillUpdates,
    loadServerTools,
    loadSkillDetail,
    loadSkillScript,
    updateSkill,
    invalidateSkill,
    invalidate,
  };
}
