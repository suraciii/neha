//! The Run slice of the fake Space: its state, reset, and command answers.

import type {
  BotActiveRunsResult,
  CommandResultMap,
  PlanEntry,
  RunItemDetail,
  RunItemDetailResult,
  RunListItem,
  RunListResult,
  RunTraceResult,
  RunView,
  Usage,
  WindowPreviewView,
} from "@/shared/api";
import type { FakeContext } from "./context";
import type { FakeSpace } from "./state";

export function runsState() {
  return {
    // What the record says about each Run. A Run this map omits has succeeded.
    // A Run can also carry the steps and actions the record holds for it, which
    // is how a reopened Chat shows what the Run already did.
    runs: {} as Record<
      string,
      {
        status: RunView["status"];
        quiet?: boolean;
        position?: number;
        busy_elsewhere?: boolean;
        approval?: string;
        steps?: { index: number; tool_calls: number; usage?: Usage | null }[];
        actions?: {
          id: string;
          step: number;
          tool: string;
          arguments?: unknown;
          server?: string | null;
          computer?: string | null;
          status: string;
          error?: string | null;
          image?: string | null;
        }[];
        // The plan the record holds for the Run, when it wrote one.
        plan?: PlanEntry[];
        // Why the Run failed, when it did before any step or action.
        error?: string | null;
        // The token counts the Run reported, as run_show answers them.
        usage?: Usage | null;
        // The last record event that changed the Run's authoritative total.
        usage_seq?: string | null;
      }
    >,
    runShows: [] as string[],
    // Process-local window metadata, keyed by Run in the client's camelCase
    // shape. run_show maps it back to the generated snake_case wire shape.
    windowPreviews: {} as Record<string, WindowPreviewView[]>,
    // The Run inspection commands' configurable answers. `run_listPages` is keyed
    // by the requested `before_seq` (the empty key is the first page); a test can
    // instead set `runList` for the fake's ordinary bot/chat/limit filtering.
    runList: [] as RunListItem[],
    // The active-work snapshot each Bot answers, when a test sets one.
    botActiveRuns: {} as Record<string, BotActiveRunsResult>,
    runListNextCursor: null as string | null,
    runListPages: {} as Record<string, RunListResult>,
    runTraces: {} as Record<string, RunTraceResult>,
    runItemDetails: {} as Record<string, RunItemDetailResult>,
    // The Runs the page stopped, in order.
    stoppedRuns: [] as string[],
    // The Subagents the page stopped, in order.
    stoppedSubagents: [] as string[],
    // A run_show answer can be held open, so a test can act while it is in flight.
    runHolds: {} as Record<
      string,
      { gate: Promise<void>; release: () => void; fail: () => void } | undefined
    >,
  };
}

export function resetRuns(space: FakeSpace): void {
  space.runs = {};
  space.runShows = [];
  space.windowPreviews = {};
  space.runList = [];
  space.botActiveRuns = {};
  space.runListNextCursor = null;
  space.runListPages = {};
  space.runTraces = {};
  space.runItemDetails = {};
  space.stoppedRuns = [];
  space.stoppedSubagents = [];
  space.runHolds = {};
}

export function runsCommand(ctx: FakeContext, name: string, args: unknown): unknown {
  const { space, emit, refuseCommand } = ctx;
  switch (name) {
    case "bot_active_runs": {
      const asked = args as { bot: string };
      const answer = space.botActiveRuns[asked.bot];
      if (!answer) throw refuseCommand("not_found", "no active work for that Bot");
      return answer satisfies CommandResultMap["bot_active_runs"];
    }
    case "run_list": {
      const asked = args as {
        bot?: string;
        chat?: string;
        thread?: string;
        before_seq?: string;
        limit?: number;
      };
      const cursor = asked.before_seq ?? "";
      if (space.runListPages[cursor])
        return space.runListPages[cursor] satisfies CommandResultMap["run_list"];
      const runs = space.runList
        .filter((entry) => asked.bot === undefined || entry.bot === asked.bot)
        .filter((entry) => asked.chat === undefined || entry.chat === asked.chat)
        .filter((entry) => asked.thread === undefined || entry.chat === asked.thread)
        .slice(0, asked.limit ?? 20);
      return {
        runs,
        ...(cursor === "" && space.runListNextCursor !== null
          ? { next_cursor: space.runListNextCursor }
          : {}),
      } satisfies CommandResultMap["run_list"];
    }
    case "run_trace": {
      const asked = args as { run: string };
      const answer = space.runTraces[asked.run];
      if (!answer) throw refuseCommand("not_found", "no such Run");
      return answer satisfies CommandResultMap["run_trace"];
    }
    case "run_item_detail": {
      const asked = args as RunItemDetail;
      const id = asked.target.kind === "step" ? asked.target.step : asked.target.action;
      const answer = space.runItemDetails[`${asked.run}:${asked.target.kind}:${id}`];
      if (!answer) throw refuseCommand("not_found", "no such Run item");
      return answer satisfies CommandResultMap["run_item_detail"];
    }
    case "run_context": {
      const asked = args as { run: string };
      return { run: asked.run } satisfies CommandResultMap["run_context"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
