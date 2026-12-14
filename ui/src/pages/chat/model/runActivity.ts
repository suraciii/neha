import type { Accessor } from "solid-js";
import { createSignal } from "solid-js";
import type { PlanEntry, PlanRead, RunActivity, ToolAction, Usage } from "@/shared/api";

interface RunActivityDeps {
  activeId: Accessor<string | null>;
  runChatOf: (run: string) => string | undefined;
  botOf: (run: string) => string | undefined;
  usageOf: (run: string) => Usage | null;
}

export function createRunActivity(deps: RunActivityDeps) {
  // The followed Run's tool activity, while it has any.
  const [activity, setActivity] = createSignal<RunActivity | null>(null);
  // A send follows its new queued Run while the Chat's previous Run keeps
  // working, so its activity stays in the same per-Run map as Group activity.
  // A Group can work on several Runs at once; the followed Run still owns
  // Stop, while every Run keeps its own activity row.
  const [groupActivities, setGroupActivities] = createSignal<Record<string, RunActivity>>({});
  // Updates one Run without making it the followed Run. Group members may see
  // several Bots work at once; only the Acting User's followed Run is stoppable.
  function updateGroupActivity(
    run: string,
    update: (current: RunActivity | null) => RunActivity | null,
  ) {
    if (!deps.activeId() || deps.runChatOf(run) !== deps.activeId()) return;
    setGroupActivities((current) => {
      const next = update(current[run] ?? null);
      const changed = { ...current };
      if (next) changed[run] = next;
      else delete changed[run];
      return changed;
    });
  }
  // The stopped Run's quiet row, when the Chat on screen has one. It outlives
  // the follow: the end it shows is the only trace the stream keeps of the
  // work, and a new Run may take the live row beside it.
  const [stoppedActivity, setStoppedActivity] = createSignal<RunActivity | null>(null);
  // The newest plan the record named for each Run, by Run. A plan belongs to one
  // Run and a Chat's row shows how much of its plan is done, so the page keeps
  // it for every Run it hears about, not only the one it follows.
  const [plans, setPlans] = createSignal<Record<string, PlanEntry[]>>({});

  // The Run moved to a new step, so the card counts the newest one.
  function noteStep(run: string, step: number) {
    const update = (current: RunActivity | null): RunActivity | null => {
      if (!current || current.run !== run) return current;
      return { ...current, step: Math.max(current.step, step) };
    };
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      return update(current);
    });
    updateGroupActivity(run, update);
  }

  // The plan the page knows for one Run, when it knows one.
  function planOf(run: string): PlanEntry[] {
    return plans()[run] ?? [];
  }

  // The Run replaced its plan. The record writes the whole list, so the newest
  // word replaces what the page held; an empty list is a plan the Bot cleared.
  function notePlan(run: string, entries: PlanEntry[]) {
    planWords[run] = (planWords[run] ?? 0) + 1;
    setPlans((current) => (current[run] === entries ? current : { ...current, [run]: entries }));
    // The card shows the plan of the Run the page follows.
    setActivity((current) =>
      current && current.run === run ? { ...current, plan: entries } : current,
    );
    updateGroupActivity(run, (current) => (current ? { ...current, plan: entries } : current));
  }

  // How many plan words the record gave one Run, and the newest read the page
  // sent about it. A read's answer adopts its plan only when no newer word and
  // no newer read landed while it was on its way, so a list the record already
  // replaced never comes back.
  const planWords: Record<string, number> = {};
  const planReads: Record<string, number> = {};

  // Marks the start of one read about a Run's plan.
  function beginPlanRead(run: string): PlanRead {
    const read = (planReads[run] ?? 0) + 1;
    planReads[run] = read;
    return { run, read, word: planWords[run] ?? 0 };
  }

  // Takes a read's plan unless a newer word or read has landed since the read
  // was sent.
  function applyPlanRead(entries: PlanEntry[], sent: PlanRead) {
    if (planReads[sent.run] !== sent.read) return;
    if ((planWords[sent.run] ?? 0) !== sent.word) return;
    setPlans((current) => ({ ...current, [sent.run]: entries }));
  }

  // A Run that ended takes its plan with it, so the map holds only Runs the page
  // can still show.
  function forgetPlan(run: string) {
    delete planWords[run];
    delete planReads[run];
    setPlans((current) => {
      if (!(run in current)) return current;
      const next = { ...current };
      delete next[run];
      return next;
    });
  }

  // The Run asked a tool to do something.
  function startAction(
    run: string,
    step: number,
    action: string,
    tool: string,
    server: string | null,
    computer: string | null = null,
  ) {
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      const known = current.actions.find((entry) => entry.action === action);
      if (known) return { ...current, step: Math.max(current.step, step) };
      return {
        ...current,
        step: Math.max(current.step, step),
        actions: [
          ...current.actions,
          { action, step, tool, server, computer, status: "running", error: null, image: null },
        ],
      };
    });
    updateGroupActivity(run, (current) => {
      const known = current?.actions.find((entry) => entry.action === action);
      if (known) return current ? { ...current, step: Math.max(current.step, step) } : null;
      const base = current ?? {
        run,
        bot: deps.botOf(run) ?? null,
        step: 0,
        actions: [],
        plan: planOf(run),
        files: [],
        error: null,
        usage: deps.usageOf(run),
      };
      return {
        ...base,
        step: Math.max(base.step, step),
        actions: [
          ...base.actions,
          { action, step, tool, server, computer, status: "running", error: null, image: null },
        ],
      };
    });
  }

  // The tool's action ended, one way or another. An action the page only heard
  // the end of still belongs to the card.
  function finishAction(
    run: string,
    step: number,
    action: string,
    status: ToolAction["status"],
    error: string | null,
    image: string | null,
  ) {
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      const known = current.actions.find((entry) => entry.action === action);
      const done = {
        ...(known ?? {
          action,
          step,
          tool: "",
          server: null,
          computer: null,
          status: "running",
          error: null,
          image: null,
        }),
        status,
        error: status === "failed" ? error : null,
        image: image ?? known?.image ?? null,
      };
      const actions = known
        ? current.actions.map((entry) => (entry.action === action ? done : entry))
        : [...current.actions, done];
      return { ...current, step: Math.max(current.step, step), actions };
    });
    updateGroupActivity(run, (current) => {
      if (!current) return null;
      const known = current.actions.find((entry) => entry.action === action);
      const done = {
        ...(known ?? {
          action,
          step,
          tool: "",
          server: null,
          computer: null,
          status: "running" as const,
          error: null,
          image: null,
        }),
        status,
        error: status === "failed" ? error : null,
        image: image ?? known?.image ?? null,
      };
      const actions = known
        ? current.actions.map((entry) => (entry.action === action ? done : entry))
        : [...current.actions, done];
      return { ...current, step: Math.max(current.step, step), actions };
    });
  }

  // The record wrote an interrupted action's end after the page settled its Run
  // as stopped. The quiet row that stop left follows the record's word, so the
  // tool reads unknown rather than the status it held when Stop was answered.
  function finishStoppedAction(
    run: string,
    step: number,
    action: string,
    status: ToolAction["status"],
    error: string | null,
    image: string | null,
  ) {
    setStoppedActivity((current) => {
      if (!current || current.run !== run) return current;
      const known = current.actions.find((entry) => entry.action === action);
      if (!known) return current;
      return {
        ...current,
        step: Math.max(current.step, step),
        actions: current.actions.map((entry) =>
          entry.action === action
            ? {
                ...entry,
                status,
                error: status === "failed" ? error : null,
                image: image ?? entry.image,
              }
            : entry,
        ),
      };
    });
  }

  // The Run produced a File, so the card can show it beside the actions.
  function noteFile(run: string, id: string) {
    setActivity((current) => {
      if (!current || current.run !== run || current.files.includes(id)) return current;
      return { ...current, files: [...current.files, id] };
    });
    updateGroupActivity(run, (current) => {
      if (!current || current.files.includes(id)) return current;
      return { ...current, files: [...current.files, id] };
    });
  }

  function adoptUsage(run: string, usage: Usage | null) {
    const update = (current: RunActivity | null): RunActivity | null =>
      current && current.run === run ? { ...current, usage: usage } : current;
    setActivity(update);
    updateGroupActivity(run, update);
  }

  function clearGroupActivities(runs: Iterable<string>) {
    setGroupActivities((current) => {
      const next = { ...current };
      for (const run of runs) delete next[run];
      return next;
    });
  }

  function reset() {
    setActivity(null);
    setStoppedActivity(null);
    setGroupActivities({});
  }

  return {
    activity,
    groupActivities,
    stoppedActivity,
    plans,
    setActivity,
    setGroupActivities,
    setStoppedActivity,
    updateGroupActivity,
    noteStep,
    planOf,
    notePlan,
    beginPlanRead,
    applyPlanRead,
    forgetPlan,
    startAction,
    finishAction,
    finishStoppedAction,
    noteFile,
    adoptUsage,
    clearGroupActivities,
    reset,
  };
}

export type RunActivityRuntime = ReturnType<typeof createRunActivity>;
