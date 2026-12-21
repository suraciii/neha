// The Board lanes stack from their own content width: the same 880px size
// container decides both the lane order and every stacked visual, so a wide
// window with a docked Thread cannot switch card styles at the 900px viewport
// breakpoint. The lane header sticks while its cards scroll, the current group
// carries the jump control, and a card says only what its state supports.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import type { AtRule, Rule } from "postcss";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, TaskState, TaskView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { noTaskFilter, type TaskFilter, type TaskRequestItem } from "@/shared/lib/domain";
import { parseSheet } from "@/test/cssAudit";
import { botUsageOf } from "@/test/fakeSpace";
import BoardTaskLanes, { type BoardTaskAttachment, type BoardTaskSource } from "./BoardLanes";

const path = "shared/ui/TaskList/BoardLanes.css";
const sheet = parseSheet(path, readFileSync(resolve(process.cwd(), "src", path), "utf8"));

function rulesIn(parent: { walkRules: (callback: (rule: Rule) => void) => void }): Rule[] {
  const rules: Rule[] = [];
  parent.walkRules((rule) => rules.push(rule));
  return rules;
}

function declarationsOf(rule: Rule): Map<string, string> {
  return new Map(
    (rule.nodes ?? [])
      .filter((node) => node.type === "decl")
      .map((node) => [node.prop, node.value.trim()]),
  );
}

function findRule(rules: Rule[], selector: string): Rule | undefined {
  return rules.find((rule) => rule.selectors.includes(selector));
}

function ruleFor(rules: Rule[], selector: string): Rule {
  const rule = findRule(rules, selector);
  if (!rule) throw new Error(`missing CSS rule ${selector}`);
  return rule;
}

function baseRules(): Rule[] {
  const layers = (sheet.root.nodes ?? []).filter(
    (node): node is AtRule => node.type === "atrule" && node.name === "layer",
  );
  return (layers[0]?.nodes ?? []).filter((node): node is Rule => node.type === "rule");
}

function stackedContainer() {
  const stacked: AtRule[] = [];
  sheet.root.walkAtRules("container", (atRule) => {
    if (atRule.params.includes("board-lanes") && atRule.params.includes("width < 880px")) {
      stacked.push(atRule);
    }
  });
  expect(stacked).toHaveLength(1);
  const [container] = stacked;
  if (!container) throw new Error("missing stacked container");
  return container;
}

describe("BoardLanes stylesheet", () => {
  it("lays the four columns out on a wash desk with 24px gutters, 8px titles, and 12px cards", () => {
    const layers = (sheet.root.nodes ?? []).filter(
      (node): node is AtRule => node.type === "atrule" && node.name === "layer",
    );
    expect(layers.map((layer) => layer.params.trim())).toEqual(["primitives"]);

    const rules = baseRules();
    const container = declarationsOf(ruleFor(rules, ".board-lanes"));
    expect(container.get("container-type")).toBe("inline-size");
    expect(container.get("container-name")).toBe("board-lanes");
    expect(container.get("width")).toBe("min(100%, 1380px)");

    const lanes = declarationsOf(ruleFor(rules, ".board-lanes__lanes"));
    expect(lanes.get("grid-template-columns")).toBe("repeat(4, minmax(0, 1fr))");
    expect(lanes.get("gap")).toBe("var(--gap-section)");

    const lane = declarationsOf(ruleFor(rules, ".board-lanes__lane"));
    expect(lane.get("display")).toBe("flex");
    expect(lane.get("gap")).toBe("var(--gap-cluster)");
    expect(declarationsOf(ruleFor(rules, ".board-lanes__stack")).get("gap")).toBe(
      "var(--gap-item)",
    );
    expect(declarationsOf(ruleFor(rules, ".board-lanes__card-copy")).get("gap")).toBe(
      "var(--gap-detail)",
    );

    // The lane heading sticks over its cards and paints the desk ground.
    const title = declarationsOf(ruleFor(rules, ".board-lanes__lane-title"));
    expect(title.get("position")).toBe("sticky");
    expect(title.get("top")).toBe("0");
    expect(title.get("background")).toBe("var(--accent-wash)");
    expect(title.get("padding")).toBe("var(--sp-2) 0 0");

    // A request summary is clamped to two lines, never expanded into a log.
    const preview = declarationsOf(ruleFor(rules, ".board-lanes__preview"));
    expect(preview.get("-webkit-line-clamp")).toBe("2");
    expect(preview.get("overflow")).toBe("hidden");
  });

  it("uses one stacked visual under 880px with the card grid and 8px lane step intact", () => {
    const stacked = stackedContainer();
    const stackedRules = rulesIn(stacked);

    expect(declarationsOf(ruleFor(stackedRules, ".board-lanes__lanes")).get("gap")).toBe(
      "var(--gap-cluster)",
    );
    expect(
      declarationsOf(ruleFor(stackedRules, ".board-lanes__lanes")).get("grid-template-columns"),
    ).toBe("minmax(0, 1fr)");
    const card = declarationsOf(ruleFor(stackedRules, ".board-lanes__card"));
    expect(card.get("display")).toBe("grid");
    expect(card.get("gap")).toBe("0 var(--gap-cluster)");
    expect(card.get("padding")).toBe("var(--sp-3) var(--sp-4)");
    expect(card.get("border-radius")).toBe("var(--r-card-phone)");
    // Every gap declaration any stacked card rule makes is that token pair: a
    // later row-gap/column-gap override cannot quietly replace the S1 spacing.
    const cardGaps = stackedRules
      .filter((rule) =>
        rule.selectors.some((selector) => /\.board-lanes__card(?![\w-])/.test(selector)),
      )
      .flatMap((rule) =>
        ["gap", "row-gap", "column-gap"].flatMap((prop) => {
          const value = declarationsOf(rule).get(prop);
          return value === undefined ? [] : [`${prop}:${value}`];
        }),
      );
    expect(cardGaps).toEqual(["gap:0 var(--gap-cluster)"]);

    const stackedTitle = declarationsOf(ruleFor(stackedRules, ".board-lanes__lane-title"));
    expect(stackedTitle.get("min-height")).toBe("52px");
    expect(stackedTitle.get("padding")).toBe("var(--sp-2) 0 0");

    const meta = declarationsOf(ruleFor(stackedRules, ".board-lanes__card-meta"));
    expect(meta.get("gap")).toBe("var(--gap-cluster)");
    expect(meta.get("margin-top")).toBe("var(--gap-cluster)");
    expect(
      stackedRules.some(
        (rule) =>
          rule.selectors.includes(".board-lanes__preview") &&
          rule.selectors.includes(".board-lanes__why") &&
          rule.selectors.includes(".board-lanes__attachment") &&
          declarationsOf(rule).get("margin-top") === "var(--gap-detail)",
      ),
    ).toBe(true);

    // The jump control only appears in the current group's header.
    const jump = declarationsOf(ruleFor(stackedRules, ".board-lanes__jump-control"));
    expect(jump.get("min-height")).toBe("var(--h-ctl-md)");

    // The 900px viewport block may only size the filter field: the old split
    // restyled stacked cards there and caused the docked-Thread jump.
    sheet.root.walkAtRules("media", (media) => {
      if (!/max-width:\s*900px/.test(media.params)) return;
      const viewportRules = rulesIn(media);
      expect(
        viewportRules.filter((rule) =>
          rule.selectors.some((selector) => selector.includes(".board-lanes__card")),
        ),
      ).toEqual([]);
    });
    expect(sheet.css).not.toContain(".board-lanes--stacked");
  });
});

function botOf(id: string, name: string): Bot {
  return {
    id,
    owner: "u1",
    name,
    computer: "c1",
    chat: `chat-${id}`,
    created: "2026-01-01T00:00:00.000Z",
    access: { kind: "owner_only" },
    computer_access: {},
    manage_bots: false,
    full_access: false,
    grants: [],
    read_grants: [],
    thinking: null,
    model: null,
    response_mode: "mentions",
    usage: botUsageOf(),
    skills: [],
    mcps: [],
  } as unknown as Bot;
}

function task(id: string, state: TaskState, overrides: Partial<TaskView> = {}): TaskView {
  return {
    task: id,
    group: "board1",
    root_message: `m-${id}`,
    thread: `m-${id}`,
    owner: "u1",
    assignee: null,
    tags: [],
    needs: [],
    state,
    active_run: null,
    claimed_by: null,
    created: "2026-01-01T00:00:00.000Z",
    changed_seq: id,
    ...overrides,
  };
}

function titlesFor(rows: TaskView[]): Record<string, string> {
  return Object.fromEntries(rows.map((row) => [row.thread, `Title ${row.task}`]));
}

interface HarnessProps {
  tasks: TaskView[] | (() => TaskView[]);
  titles?: Record<string, string>;
  bots?: Bot[];
  requestEntries?: Record<string, TaskRequestItem[]>;
  dependentsByTask?: Record<string, number>;
  sourceOf?: (row: TaskView) => BoardTaskSource | null;
  attachmentOf?: (row: TaskView) => BoardTaskAttachment | null;
  filtersOpen?: boolean;
  emptyTitle?: string;
  emptyDescription?: string;
  initialFilter?: TaskFilter;
  onOpen?: (row: TaskView) => void;
  restoreFocus?: string | null;
  onFocusRestored?: () => void;
}

function Harness(props: HarnessProps) {
  const [filter, setFilter] = createSignal<TaskFilter>(props.initialFilter ?? noTaskFilter());
  const [filtersOpen, setFiltersOpen] = createSignal(props.filtersOpen ?? false);
  const rows = () => (typeof props.tasks === "function" ? props.tasks() : props.tasks);
  return (
    <div data-test-scroll style={{ "overflow-y": "auto" }}>
      <BoardTaskLanes
        tasks={rows()}
        titles={props.titles ?? titlesFor(rows())}
        bots={props.bots ?? []}
        filter={filter()}
        filtersOpen={filtersOpen()}
        onFiltersOpenChange={setFiltersOpen}
        onFilterChange={setFilter}
        requestEntries={props.requestEntries}
        dependentsByTask={props.dependentsByTask}
        sourceOf={props.sourceOf}
        attachmentOf={props.attachmentOf}
        emptyTitle={props.emptyTitle}
        emptyDescription={props.emptyDescription}
        onOpen={props.onOpen ?? (() => {})}
        restoreFocus={props.restoreFocus ?? null}
        onFocusRestored={props.onFocusRestored}
      />
    </div>
  );
}

function cardsIn(container: ParentNode, lane: string): string[] {
  return [
    ...container.querySelectorAll<HTMLButtonElement>(`[data-lane="${lane}"] [data-task]`),
  ].map((card) => card.dataset.task ?? "");
}

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  flush(() => setLocale("en-US"));
});

describe("BoardTaskLanes cards", () => {
  it("orders ready before waiting, and own requests before failures and other blocks", async () => {
    const rows = [
      task("wait-1", "waiting", { needs: ["ready-1"] }),
      task("ready-1", "ready"),
      task("wait-2", "waiting", { needs: ["gone"] }),
      task("blocked-1", "blocked"),
      task("failed-1", "failed"),
      task("ask-1", "blocked"),
      task("ask-2", "blocked"),
      task("approval-1", "blocked"),
      task("claimed-1", "claimed", { assignee: "bot-a", claimed_by: "bot-b" }),
      task("done-1", "completed"),
    ];
    const requestEntries: Record<string, TaskRequestItem[]> = {
      "ask-1": [{ id: "q1", kind: "question", summary: "Which colour?" }],
      "ask-2": [
        { id: "q2", kind: "question", summary: "Which room?" },
        { id: "a1", kind: "approval", summary: "Write the report" },
      ],
      "approval-1": [{ id: "a2", kind: "approval", summary: "Use the browser" }],
    };
    const view = render(() => (
      <Harness
        tasks={rows}
        bots={[botOf("bot-a", "Assigned"), botOf("bot-b", "Worker")]}
        requestEntries={requestEntries}
        attachmentOf={(row) =>
          row.task === "done-1" ? { icon: "book", label: "Includes a Page" } : null
        }
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__lane")).toHaveLength(4),
    );

    // The to-do lane reads ready first, then waiting work in its original order.
    expect(cardsIn(view.container, "todo")).toEqual(["ready-1", "wait-1", "wait-2"]);
    expect(
      view.container.querySelector('[data-task="wait-1"] .board-lanes__why')?.textContent,
    ).toContain("Title ready-1");
    expect(
      view.container.querySelector('[data-task="wait-2"] .board-lanes__why')?.textContent,
    ).toContain("Waiting on prerequisites");
    expect(
      view.container.querySelector('[data-task="ready-1"] .board-lanes__why')?.textContent,
    ).toContain("Ready to claim");

    // Needs attention: own requests first, then the failed run, then other blocks.
    expect(cardsIn(view.container, "attention")).toEqual([
      "ask-1",
      "ask-2",
      "approval-1",
      "failed-1",
      "blocked-1",
    ]);
    // The lane counts the Tasks, not each of their requests.
    expect(
      view.container.querySelector('[data-lane="attention"] .board-lanes__count')?.textContent,
    ).toBe("5");
    const ask = view.container.querySelector('[data-task="ask-1"]');
    expect(ask?.querySelector(".board-lanes__request")?.textContent).toContain("Waiting on you");
    expect(ask?.querySelector(".board-lanes__preview")?.textContent).toBe("Which colour?");
    // A request replaces the generic blocked line with the safe summary.
    expect(ask?.querySelector(".board-lanes__why")).toBeNull();
    // Several requests on one Task carry the count in the chip.
    const many = view.container.querySelector('[data-task="ask-2"]');
    expect(many?.querySelector(".board-lanes__request")?.textContent).toContain(
      "Waiting on you · 2",
    );
    expect(many?.querySelector(".board-lanes__preview")?.textContent).toBe("Which room?");
    expect(
      view.container.querySelector('[data-task="approval-1"] .board-lanes__request')?.textContent,
    ).toContain("Waiting for your approval");
    expect(
      view.container.querySelector('[data-task="failed-1"] .board-lanes__why')?.textContent,
    ).toContain("Run failed");
    expect(
      view.container.querySelector('[data-task="failed-1"] .board-lanes__why')?.className,
    ).toContain("board-lanes__why--failed");
    expect(
      view.container.querySelector('[data-task="blocked-1"] .board-lanes__why')?.textContent,
    ).toContain("Waiting for a reply");

    // The Bot working the Task leads the assignment; no invented percentage.
    const claimed = view.container.querySelector('[data-task="claimed-1"]');
    expect(claimed?.querySelector(".board-lanes__person")?.textContent).toContain("Worker");
    expect(claimed?.querySelector(".board-lanes__person")?.textContent).not.toContain("Assigned");
    expect(claimed?.textContent).not.toContain("%");

    // A reliable attachment is one quiet line inside the same card button.
    const done = view.container.querySelector('[data-task="done-1"]');
    expect(done?.querySelector(".board-lanes__attachment")?.textContent).toContain(
      "Includes a Page",
    );
    expect(done?.querySelectorAll("button")).toHaveLength(0);
  });

  it("shows a source instead of labels in the overview and keeps labels on a Board", () => {
    const rows = [
      task("board-card", "ready", { group: "board1", tags: ["design"] }),
      task("group-card", "ready", { group: "group1", tags: ["teaching"] }),
      task("unknown-card", "ready", { group: "gone", tags: ["misc"] }),
    ];
    const sources: Record<string, BoardTaskSource> = {
      board1: { icon: "kanban", label: "Launch Board" },
      group1: { icon: "users", label: "Design Group" },
    };
    const view = render(() => (
      <Harness
        tasks={rows}
        sourceOf={(row) => sources[row.group] ?? null}
        dependentsByTask={{ "board-card": 2 }}
      />
    ));
    const board = view.container.querySelector('[data-task="board-card"]');
    expect(board?.querySelector(".board-lanes__source")?.textContent).toContain("Launch Board");
    expect(
      board?.querySelector(".board-lanes__source use")?.getAttribute("href") ??
        board?.querySelector(".board-lanes__source use")?.getAttribute("xlink:href"),
    ).toContain("i-kanban");
    expect(board?.querySelector(".board-lanes__labels")).toBeNull();
    expect(board?.querySelector(".board-lanes__ahead")?.textContent).toContain("2 Tasks");

    const group = view.container.querySelector('[data-task="group-card"]');
    expect(group?.querySelector(".board-lanes__source")?.textContent).toContain("Design Group");
    expect(group?.querySelector(".board-lanes__source use")?.getAttribute("href")).toContain(
      "i-users",
    );
    expect(group?.querySelector(".board-lanes__labels")).toBeNull();

    // Unknown source: omit it rather than guessing or leaking a raw id.
    const unknown = view.container.querySelector('[data-task="unknown-card"]');
    expect(unknown?.querySelector(".board-lanes__source")).toBeNull();
    expect(unknown?.querySelector(".board-lanes__labels")).toBeNull();
    expect(unknown?.textContent).not.toContain("gone");

    // A single Board shows labels and never a source.
    const single = render(() => (
      <Harness tasks={rows} dependentsByTask={{ "board-card": 2 }} attachmentOf={() => null} />
    ));
    const labeled = single.container.querySelector('[data-task="board-card"]');
    expect(labeled?.querySelector(".board-lanes__source")).toBeNull();
    expect(labeled?.querySelector(".board-lanes__labels")?.textContent).toBe("design");
    expect(labeled?.querySelector(".board-lanes__ahead")?.textContent).toContain("2 Tasks");
  });

  it("folds canceled work and shows its source in the overview", async () => {
    const rows = [
      task("active", "ready", { tags: ["keep"] }),
      task("canceled", "canceled", { tags: ["done"], group: "group1" }),
    ];
    const view = render(() => (
      <Harness
        tasks={rows}
        filtersOpen
        sourceOf={(row) =>
          row.group === "group1" ? { icon: "users", label: "Design Group" } : null
        }
      />
    ));
    const details = view.container.querySelector<HTMLDetailsElement>(".board-lanes__canceled");
    if (!details) throw new Error("no canceled section");
    expect(details.open).toBe(false);

    // Matching only canceled work opens the fold and hides the four empty lanes.
    const scope = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (chip) => chip.textContent?.trim() === "done",
    );
    if (!scope) throw new Error("no canceled tag chip");
    flush(() => fireEvent.click(scope));
    await waitFor(() => expect(details.open).toBe(true));
    expect(view.container.querySelectorAll("[data-lane]")).toHaveLength(0);
    const canceled = view.container.querySelector('[data-task="canceled"]');
    expect(canceled?.querySelector(".board-lanes__source")?.textContent).toContain("Design Group");
    expect(canceled?.querySelector(".board-lanes__labels")).toBeNull();
  });

  it("distinguishes no Tasks from no filter match through its empty copy", () => {
    const empty = render(() => (
      <Harness
        tasks={[]}
        emptyTitle="No readable Tasks yet."
        emptyDescription="Tasks you can read appear here."
      />
    ));
    expect(empty.container.querySelector(".empty-state")?.textContent).toContain(
      "No readable Tasks yet.",
    );
    expect(empty.container.querySelector(".empty-state")?.textContent).toContain(
      "Tasks you can read appear here.",
    );

    const filtered = render(() => <Harness tasks={[task("t1", "ready", { tags: ["design"] })]} />);
    expect(filtered.container.querySelector(".board-lanes--sparse")).toBeTruthy();
    // Filtering by an assignee with no match leaves the filter empty state.
    const noMatch = render(() => (
      <Harness
        tasks={[task("t1", "ready", { tags: ["design"] })]}
        initialFilter={{ tags: [], assignee: "bot-gone" }}
        emptyTitle="No readable Tasks yet."
        emptyDescription="Tasks you can read appear here."
      />
    ));
    expect(noMatch.container.querySelector(".empty-state")?.textContent).toContain(
      "No Tasks match these filters.",
    );
    expect(noMatch.container.querySelector(".empty-state")?.textContent).not.toContain(
      "No readable Tasks yet.",
    );
    expect(noMatch.container.querySelector(".empty-state button")?.textContent).toContain(
      "Clear filters",
    );
  });

  it("auto-opens only when the visible set becomes canceled-only and keeps a manual fold choice through refreshes", async () => {
    const [rows, setRows] = createSignal<TaskView[]>([
      task("active", "ready", { tags: ["keep"] }),
      task("canceled-a", "canceled", { tags: ["dim"] }),
    ]);
    const view = render(() => <Harness tasks={rows} filtersOpen />);
    const details = () =>
      view.container.querySelector<HTMLDetailsElement>(".board-lanes__canceled");
    const toggle = () => {
      const summary = details()?.querySelector<HTMLElement>("summary");
      if (!summary) throw new Error("no canceled summary");
      flush(() => fireEvent.click(summary));
    };
    const chip = (label: string) => {
      const found = [
        ...view.container.querySelectorAll<HTMLButtonElement>(".board-lanes__filter-panel .chip"),
      ].find((known) => known.textContent?.trim() === label);
      if (!found) throw new Error(`no filter chip ${label}`);
      flush(() => fireEvent.click(found));
    };
    const open = () => details()?.open ?? false;

    // Mixed work keeps the canceled fold closed.
    expect(details()).toBeTruthy();
    expect(open()).toBe(false);

    // Filtering down to canceled-only opens it automatically.
    chip("dim");
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );
    await waitFor(() => expect(open()).toBe(true));

    // A manual close survives a refresh with new Task arrays and a new count
    // while the visible set stays canceled-only.
    toggle();
    await waitFor(() => expect(open()).toBe(false));
    flush(() =>
      setRows([
        task("active", "ready", { tags: ["keep"] }),
        task("canceled-a", "canceled", { tags: ["dim"] }),
        task("canceled-b", "canceled", { tags: ["dim"] }),
      ]),
    );
    await waitFor(() => expect(details()?.querySelectorAll("[data-task]")).toHaveLength(2));
    expect(open()).toBe(false);

    // A manual open also survives another refresh while the condition holds.
    toggle();
    await waitFor(() => expect(open()).toBe(true));
    flush(() =>
      setRows([
        task("active", "ready", { tags: ["keep"] }),
        task("canceled-a", "canceled", { tags: ["dim"] }),
        task("canceled-b", "canceled", { tags: ["dim"] }),
        task("canceled-c", "canceled", { tags: ["dim"] }),
      ]),
    );
    await waitFor(() => expect(details()?.querySelectorAll("[data-task]")).toHaveLength(3));
    expect(open()).toBe(true);

    // Leaving canceled-only keeps the manual choice; entering it again opens.
    toggle();
    await waitFor(() => expect(open()).toBe(false));
    chip("All tags");
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(4),
    );
    expect(open()).toBe(false);
    chip("dim");
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(3),
    );
    await waitFor(() => expect(open()).toBe(true));

    // No canceled Task left resets the fold; a later mixed refresh stays closed.
    flush(() => setRows([task("active", "ready", { tags: ["keep"] })]));
    await waitFor(() => expect(details()).toBeNull());
    chip("All tags");
    await waitFor(() => expect(view.container.querySelector('[data-task="active"]')).toBeTruthy());
    flush(() =>
      setRows([
        task("active", "ready", { tags: ["keep"] }),
        task("canceled-d", "canceled", { tags: ["dim"] }),
      ]),
    );
    await waitFor(() => expect(details()).toBeTruthy());
    expect(open()).toBe(false);

    // Manual open in a mixed set is preserved across a normal Task refresh.
    toggle();
    await waitFor(() => expect(open()).toBe(true));
    flush(() =>
      setRows([
        task("active", "ready", { tags: ["keep"] }),
        task("active-2", "ready", { tags: ["keep"] }),
        task("canceled-d", "canceled", { tags: ["dim"] }),
      ]),
    );
    await waitFor(() => expect(view.container.querySelectorAll("[data-task]")).toHaveLength(3));
    expect(open()).toBe(true);
  });
});

describe("BoardTaskLanes stacked jump", () => {
  function narrowMatchMedia(reduced: boolean) {
    return (query: string) => {
      const listeners = new Set<(event: MediaQueryListEvent) => void>();
      return {
        get matches() {
          if (query.includes("prefers-reduced-motion")) return reduced;
          return query.includes("max-width: 900px");
        },
        media: query,
        onchange: null,
        addEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => {
          listeners.add(listener);
        },
        removeEventListener: (_type: string, listener: (event: MediaQueryListEvent) => void) => {
          listeners.delete(listener);
        },
        addListener: (listener: (event: MediaQueryListEvent) => void) => listeners.add(listener),
        removeListener: (listener: (event: MediaQueryListEvent) => void) =>
          listeners.delete(listener),
        dispatchEvent: () => true,
      } as unknown as MediaQueryList;
    };
  }

  it("lists the groups with counts, scrolls on jump, and follows manual scroll without a stale highlight", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const originalScrollIntoView = HTMLElement.prototype.scrollIntoView;
    const scrollIntoView = vi.fn();
    HTMLElement.prototype.scrollIntoView = scrollIntoView;
    const headingTops: Record<string, number> = {
      attention: 10,
      doing: 200,
      todo: 380,
      done: 560,
    };
    HTMLElement.prototype.getBoundingClientRect = function () {
      const rect = originalRect.call(this);
      if (this.classList?.contains("board-lanes")) {
        return { ...rect, width: 700, height: 900, top: 0 } as DOMRect;
      }
      if (this.hasAttribute("data-test-scroll") || this.hasAttribute("data-test-page")) {
        return { ...rect, width: 700, height: 400, top: 0 } as DOMRect;
      }
      if (this.classList?.contains("board-lanes__lane-title")) {
        const lane = this.closest<HTMLElement>("[data-lane]")?.dataset.lane ?? "";
        return { ...rect, top: headingTops[lane] ?? 0, height: 52 } as DOMRect;
      }
      return rect;
    };
    try {
      const rows = [
        task("attention-1", "blocked"),
        task("doing-1", "claimed"),
        task("todo-1", "ready"),
        task("done-1", "completed"),
      ];
      const view = render(() => (
        <div data-test-page>
          <Harness tasks={rows} />
        </div>
      ));
      await waitFor(() =>
        expect(
          [...view.container.querySelectorAll(".board-lanes__lane")].map((lane) =>
            lane.getAttribute("data-lane"),
          ),
        ).toEqual(["attention", "doing", "todo", "done"]),
      );

      // Only the current group's header carries the jump control.
      await waitFor(() =>
        expect(
          view.container.querySelector(
            '[data-lane="attention"] .board-lanes__lane-title.is-current',
          ),
        ).toBeTruthy(),
      );
      expect(view.container.querySelectorAll(".board-lanes__jump-control")).toHaveLength(1);

      // A manual scroll moves the current group and the jump control with it.
      headingTops.attention = -180;
      headingTops.doing = -10;
      headingTops.todo = 150;
      headingTops.done = 330;
      view.container.querySelector("[data-test-scroll]")?.dispatchEvent(new Event("scroll"));
      window.dispatchEvent(new Event("scroll"));
      await waitFor(() =>
        expect(
          view.container.querySelector('[data-lane="doing"] .board-lanes__lane-title.is-current'),
        ).toBeTruthy(),
      );
      expect(
        view.container.querySelector('[data-lane="attention"] .board-lanes__lane-title.is-current'),
      ).toBeNull();
      expect(
        view.container.querySelector('[data-lane="doing"] .board-lanes__jump-control'),
      ).toBeTruthy();

      // Scrolling back up clears the earlier highlight rather than keeping it.
      headingTops.attention = 10;
      headingTops.doing = 200;
      headingTops.todo = 380;
      headingTops.done = 560;
      view.container.querySelector("[data-test-scroll]")?.dispatchEvent(new Event("scroll"));
      window.dispatchEvent(new Event("scroll"));
      await waitFor(() =>
        expect(
          view.container.querySelector(
            '[data-lane="attention"] .board-lanes__lane-title.is-current',
          ),
        ).toBeTruthy(),
      );

      // The jump menu lists every group with its Task count.
      const trigger = view.container.querySelector<HTMLButtonElement>(".board-lanes__jump-control");
      if (!trigger) throw new Error("no jump control");
      flush(() => fireEvent.click(trigger));
      await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
      const items = [...document.querySelectorAll<HTMLButtonElement>("[data-lane-jump]")];
      expect(items.map((item) => item.dataset.laneJump)).toEqual([
        "attention",
        "doing",
        "todo",
        "done",
      ]);
      expect(items.map((item) => item.textContent)).toEqual([
        "Needs attention1",
        "In progress1",
        "To start1",
        "Completed1",
      ]);
      const done = items.find((item) => item.dataset.laneJump === "done");
      if (!done) throw new Error("no Completed jump row");
      flush(() => fireEvent.click(done));
      expect(scrollIntoView).toHaveBeenCalledWith({
        block: "start",
        behavior: "smooth",
      });
      await waitFor(() =>
        expect(
          view.container.querySelector('[data-lane="done"] .board-lanes__lane-title.is-current'),
        ).toBeTruthy(),
      );
      view.unmount();

      // Reduced motion jumps without smooth scrolling.
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: narrowMatchMedia(true),
      });
      scrollIntoView.mockClear();
      headingTops.attention = 10;
      const reduced = render(() => (
        <div data-test-page>
          <Harness tasks={rows} />
        </div>
      ));
      await waitFor(() =>
        expect(reduced.container.querySelector(".board-lanes__jump-control")).toBeTruthy(),
      );
      flush(() =>
        fireEvent.click(
          reduced.container.querySelector<HTMLButtonElement>(".board-lanes__jump-control")!,
        ),
      );
      await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
      const doneReduced = document.querySelector<HTMLButtonElement>('[data-lane-jump="done"]');
      if (!doneReduced) throw new Error("no Completed jump row");
      flush(() => fireEvent.click(doneReduced));
      expect(scrollIntoView).toHaveBeenCalledWith({
        block: "start",
        behavior: "auto",
      });
    } finally {
      HTMLElement.prototype.getBoundingClientRect = originalRect;
      if (originalScrollIntoView === undefined) {
        delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView;
      } else {
        HTMLElement.prototype.scrollIntoView = originalScrollIntoView;
      }
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("keeps the jump control on the last group when the list reaches its end", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    const headingTops: Record<string, number> = {
      attention: 10,
      doing: 200,
      todo: 380,
      done: 560,
    };
    HTMLElement.prototype.getBoundingClientRect = function () {
      const rect = originalRect.call(this);
      if (this.classList?.contains("board-lanes")) {
        return { ...rect, width: 700, height: 900, top: 0 } as DOMRect;
      }
      if (this.hasAttribute("data-test-scroll")) {
        return { ...rect, width: 700, height: 400, top: 0 } as DOMRect;
      }
      if (this.classList?.contains("board-lanes__lane-title")) {
        const lane = this.closest<HTMLElement>("[data-lane]")?.dataset.lane ?? "";
        return { ...rect, top: headingTops[lane] ?? 0, height: 52 } as DOMRect;
      }
      return rect;
    };
    try {
      const rows = [
        task("attention-1", "blocked"),
        task("doing-1", "claimed"),
        task("todo-1", "ready"),
        task("done-1", "completed"),
      ];
      const view = render(() => <Harness tasks={rows} />);
      await waitFor(() =>
        expect(
          view.container.querySelector(
            '[data-lane="attention"] .board-lanes__lane-title.is-current',
          ),
        ).toBeTruthy(),
      );

      const scroller = view.container.querySelector<HTMLElement>("[data-test-scroll]");
      if (!scroller) throw new Error("no test scroller");
      Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 400 });
      Object.defineProperty(scroller, "scrollHeight", { configurable: true, value: 1000 });
      // At the end the Completed heading is still below the viewport top: the
      // scroll container, not a heading crossing the top, decides the group.
      headingTops.attention = -900;
      headingTops.doing = -10;
      headingTops.todo = 180;
      headingTops.done = 403;
      scroller.scrollTop = 600;
      scroller.dispatchEvent(new Event("scroll"));
      await waitFor(() =>
        expect(
          view.container.querySelector('[data-lane="done"] .board-lanes__lane-title.is-current'),
        ).toBeTruthy(),
      );
      expect(view.container.querySelectorAll(".board-lanes__jump-control")).toHaveLength(1);
      expect(
        view.container.querySelector('[data-lane="done"] .board-lanes__jump-control'),
      ).toBeTruthy();

      // Leaving the end restores the normal heading-at-top reading.
      scroller.scrollTop = 300;
      scroller.dispatchEvent(new Event("scroll"));
      await waitFor(() =>
        expect(
          view.container.querySelector('[data-lane="doing"] .board-lanes__lane-title.is-current'),
        ).toBeTruthy(),
      );
      expect(
        view.container.querySelector('[data-lane="doing"] .board-lanes__jump-control'),
      ).toBeTruthy();
    } finally {
      HTMLElement.prototype.getBoundingClientRect = originalRect;
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });
});
