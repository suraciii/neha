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
import BoardTaskLanes, {
  type BoardTaskAttachment,
  BoardTaskFilter,
  type BoardTaskSource,
  focusTaskFilterAfterClear,
} from "./BoardLanes";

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
  it("lays the four columns out on a wash desk with one opaque, measured lane title", () => {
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
    expect(lane.get("gap")).toBe("0");
    const stack = declarationsOf(ruleFor(rules, ".board-lanes__stack"));
    expect(stack.get("gap")).toBe("var(--gap-item)");
    // The stack is one flexible column: no card's min-content widens the lane
    // past 879/880 or a 1440 column, and each row can shrink its own content.
    expect(stack.get("grid-template-columns")).toBe("minmax(0, 1fr)");
    expect(stack.get("min-width")).toBe("0");
    expect(declarationsOf(ruleFor(rules, ".board-lanes__stack > li")).get("min-width")).toBe("0");
    expect(declarationsOf(ruleFor(rules, ".board-lanes__card")).get("min-width")).toBe("0");
    expect(declarationsOf(ruleFor(rules, ".board-lanes__card-copy")).get("gap")).toBe(
      "var(--gap-detail)",
    );

    // The lane heading sticks over its cards, paints the desk ground solidly
    // (no lingering gradient that lets a scrolled card show through), and
    // touches the first card with no transparent gap.
    const title = declarationsOf(ruleFor(rules, ".board-lanes__lane-title"));
    expect(title.get("position")).toBe("sticky");
    expect(title.get("top")).toBe("0");
    expect(title.get("background")).toBe("var(--accent-wash)");
    expect(title.get("padding")).toBe("0");
    expect(findRule(rules, ".board-lanes__lane-title::after")).toBeUndefined();
    expect(sheet.css).not.toContain("linear-gradient");

    // A request summary is clamped to two lines, never expanded into a log.
    const preview = declarationsOf(ruleFor(rules, ".board-lanes__preview"));
    expect(preview.get("-webkit-line-clamp")).toBe("2");
    expect(preview.get("overflow")).toBe("hidden");

    // The dependency reason and the waiting Tasks sit together under the name;
    // the executor and source read as a second layer.
    const reasons = declarationsOf(ruleFor(rules, ".board-lanes__reasons"));
    expect(reasons.get("gap")).toBe("var(--gap-detail)");
    const meta = declarationsOf(ruleFor(rules, ".board-lanes__card-meta"));
    expect(meta.get("margin-top")).toBe("var(--gap-item)");
    expect(meta.get("gap")).toBe("var(--gap-cluster)");
    expect(declarationsOf(ruleFor(rules, ".board-lanes__card-name")).get("font-size")).toBe(
      "var(--text-lg)",
    );
    expect(declarationsOf(ruleFor(rules, ".board-lanes__why")).get("font-size")).toBe(
      "var(--text-md)",
    );

    // The executor name stays on one horizontal line; a long name shortens
    // with an ellipsis rather than breaking one character per line, and a long
    // request label wraps inside a narrow lane.
    const personName = declarationsOf(ruleFor(rules, ".board-lanes__person > span"));
    expect(personName.get("white-space")).toBe("nowrap");
    expect(personName.get("overflow")).toBe("hidden");
    expect(personName.get("text-overflow")).toBe("ellipsis");
    expect(personName.get("min-width")).toBe("0");
    const request = declarationsOf(ruleFor(rules, ".board-lanes__card-head .board-lanes__request"));
    expect(request.get("max-width")).toBe("100%");
    expect(request.get("white-space")).toBe("normal");

    // Every card is one whole target: no extra trailing chevron duplicates
    // the button's own affordance.
    expect(findRule(rules, ".board-lanes__go")).toBeUndefined();
    expect(sheet.css).not.toContain(".board-lanes__go");
  });

  it("uses one stacked visual under 880px with measured sticky shift and compact completed rows", () => {
    const stacked = stackedContainer();
    const stackedRules = rulesIn(stacked);

    expect(declarationsOf(ruleFor(stackedRules, ".board-lanes__lanes")).get("gap")).toBe(
      "var(--gap-group)",
    );
    expect(
      declarationsOf(ruleFor(stackedRules, ".board-lanes__lanes")).get("grid-template-columns"),
    ).toBe("minmax(0, 1fr)");
    const card = declarationsOf(ruleFor(stackedRules, ".board-lanes__card"));
    expect(card.get("display")).toBe("grid");
    expect(card.get("gap")).toBe("var(--gap-detail) 0");
    expect(card.get("padding")).toBe("var(--sp-3) var(--sp-4)");
    expect(declarationsOf(ruleFor(baseRules(), ".board-lanes__card")).get("border-radius")).toBe(
      "var(--r-card-phone)",
    );

    const stackedTitle = declarationsOf(ruleFor(stackedRules, ".board-lanes__lane-title"));
    expect(stackedTitle.get("min-height")).toBe("52px");
    expect(stackedTitle.get("font-size")).toBe("var(--text-title)");
    expect(stackedTitle.get("transform")).toBe("translateY(var(--board-lane-shift, 0px))");

    const meta = declarationsOf(ruleFor(stackedRules, ".board-lanes__card-meta"));
    expect(meta.get("margin-top")).toBe("var(--gap-cluster)");
    expect(declarationsOf(ruleFor(baseRules(), ".board-lanes__card-meta")).get("gap")).toBe(
      "var(--gap-cluster)",
    );

    // The current group's title becomes the jump control target.
    const jump = declarationsOf(ruleFor(stackedRules, ".board-lanes__jump-control"));
    expect(jump.get("min-height")).toBe("var(--h-ctl-md)");

    // Completed and canceled work share one ground with inset row dividers;
    // each row stays a full target.
    const doneStack = declarationsOf(
      ruleFor(stackedRules, '.board-lanes__lane[data-lane="done"] .board-lanes__stack'),
    );
    expect(doneStack.get("display")).toBe("block");
    expect(doneStack.get("border")).toBe("1px solid var(--line)");
    expect(doneStack.get("background")).toBe("var(--raised)");
    const compactCard = declarationsOf(
      ruleFor(stackedRules, '.board-lanes__lane[data-lane="done"] .board-lanes__card'),
    );
    expect(compactCard.get("border")).toBe("0");
    expect(compactCard.get("border-radius")).toBe("0");
    expect(compactCard.get("background")).toBe("transparent");
    expect(compactCard.get("min-height")).toBe("var(--h-ctl-lg)");
    const forcedColors: AtRule[] = [];
    stacked.walkAtRules("media", (media) => {
      if (media.params.trim() === "(forced-colors: none)") forcedColors.push(media);
    });
    expect(forcedColors).toHaveLength(1);
    const [forcedColorsMedia] = forcedColors;
    if (!forcedColorsMedia) throw new Error("missing forced-colors focus scope");
    const compactFocus = rulesIn(forcedColorsMedia).find((rule) =>
      rule.selectors.includes(
        '.board-lanes__lane[data-lane="done"] .board-lanes__card:focus-visible',
      ),
    );
    if (!compactFocus) throw new Error("missing compact completed-row focus ring");
    expect(compactFocus.selectors).toContain(
      ".board-lanes__canceled .board-lanes__card:focus-visible",
    );
    const compactRing = declarationsOf(compactFocus);
    expect(compactRing.get("--focus-ring")).toMatch(
      /^inset 0 0 0 1px var\(--ink\),\s*inset 0 0 0 4px var\(--ink-hover\)$/,
    );
    // The shared focus rule still owns the paint; only its token is inset for
    // the clipped compact rows, and forced-colors keeps the native outline.
    expect(compactRing.has("box-shadow")).toBe(false);
    expect(
      declarationsOf(ruleFor(rulesIn(sheet.root), ".board-lanes__card:focus-visible")).get(
        "box-shadow",
      ),
    ).toBe("var(--focus-ring)");
    // The executor column takes its natural width (capped at half the row)
    // instead of collapsing to a single character.
    expect(compactCard.get("grid-template-columns")).toBe("minmax(0, 1fr) fit-content(50%)");
    const compactPerson = declarationsOf(
      ruleFor(stackedRules, '.board-lanes__lane[data-lane="done"] .board-lanes__person'),
    );
    expect(compactPerson.get("min-width")).toBe("0");
    // The executor stays inside its own track, so a long nowrap name shortens
    // there instead of pressing the title beside it or cutting the avatar. The
    // compact rows apply under `board-lanes (width < 880px)`, which covers both
    // the 320px and 390px phones.
    expect(compactPerson.get("max-width")).toBe("100%");
    expect(
      declarationsOf(ruleFor(stackedRules, ".board-lanes__canceled .board-lanes__person")).get(
        "max-width",
      ),
    ).toBe("100%");
    const separator = stackedRules.find((rule) =>
      rule.selectors.some((selector) => selector.includes("li + li::before")),
    );
    if (!separator) throw new Error("missing compact row separator");
    const divider = declarationsOf(separator);
    expect(divider.get("right")).toBe("var(--sp-4)");
    expect(divider.get("left")).toBe("var(--sp-4)");
    expect(divider.get("content")).toBe('""');

    // Labels stay on a phone card instead of being dropped at 560px.
    const hiddenLabels: string[] = [];
    sheet.root.walkAtRules("media", (media) => {
      if (!/max-width:\s*560px/.test(media.params)) return;
      for (const rule of rulesIn(media)) {
        if (!rule.selectors.some((selector) => selector.includes(".board-lanes__labels"))) continue;
        if (declarationsOf(rule).get("display") === "none") hiddenLabels.push(media.params);
      }
    });
    expect(hiddenLabels).toEqual([]);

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

  it("keeps the filter panel and summary above the lanes as their own controls", () => {
    const rules = baseRules();
    const filter = declarationsOf(ruleFor(rules, ".task-filter"));
    expect(filter.get("flex")).toBe("none");
    const inner = declarationsOf(ruleFor(rules, ".task-filter__inner"));
    expect(inner.get("width")).toBe("min(100%, 1380px)");
    expect(declarationsOf(ruleFor(rules, ".task-filter__open")).get("min-height")).toBe(
      "var(--h-ctl-md)",
    );
    expect(declarationsOf(ruleFor(rules, ".board-lanes__filter-panel")).get("background")).toBe(
      "var(--ground)",
    );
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
  let filterTrigger: HTMLButtonElement | undefined;
  let filterPanel: HTMLDivElement | undefined;
  const focusAfterFilterCleared = () => focusTaskFilterAfterClear(filterPanel, filterTrigger);
  return (
    <div>
      <button
        type="button"
        data-test-filter-trigger
        ref={(element) => {
          filterTrigger = element;
        }}
      >
        Filter Tasks
      </button>
      <BoardTaskFilter
        tasks={rows()}
        bots={props.bots ?? []}
        filter={filter()}
        open={filtersOpen()}
        onOpenChange={setFiltersOpen}
        onFilterChange={setFilter}
        onFilterCleared={focusAfterFilterCleared}
        panelRef={(element) => {
          filterPanel = element;
        }}
      />
      <div data-test-scroll style={{ "overflow-y": "auto" }}>
        <BoardTaskLanes
          tasks={rows()}
          titles={props.titles ?? titlesFor(rows())}
          bots={props.bots ?? []}
          filter={filter()}
          onFilterChange={setFilter}
          onFilterCleared={focusAfterFilterCleared}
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
  vi.unstubAllGlobals();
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

  it("summarizes an active filter above the lanes and lets the reader edit or clear it", async () => {
    const rows = [
      task("design-1", "ready", { tags: ["design"] }),
      task("review-1", "ready", { tags: ["review"] }),
    ];
    const view = render(() => (
      <Harness tasks={rows} initialFilter={{ tags: ["design"], assignee: null }} />
    ));
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(1),
    );

    // The summary is a sibling of the scrolling lanes, never part of them.
    const filter = view.container.querySelector(".task-filter");
    const scroller = view.container.querySelector("[data-test-scroll]");
    expect(filter).toBeTruthy();
    expect(scroller?.contains(filter)).toBe(false);
    const summary = view.container.querySelector<HTMLButtonElement>(".task-filter__open");
    if (!summary) throw new Error("no filter summary");
    expect(summary.textContent).toContain("design");
    expect(summary.textContent).toContain("1 shown");
    expect(summary.getAttribute("aria-label")).toContain("design");
    expect(
      view.container
        .querySelector<HTMLButtonElement>(".task-filter__clear")
        ?.getAttribute("aria-label"),
    ).toBe("Clear filters");

    // The summary opens the panel with the current choice already selected.
    flush(() => fireEvent.click(summary));
    await waitFor(() =>
      expect(view.container.querySelector(".board-lanes__filter-panel")).toBeTruthy(),
    );
    await waitFor(() =>
      expect(
        view.container
          .querySelector(".board-lanes__filter-panel")
          ?.contains(document.activeElement),
      ).toBe(true),
    );
    expect(view.container.querySelector(".task-filter__open")).toBeNull();
    const design = [...view.container.querySelectorAll<HTMLButtonElement>(".chip")].find(
      (chip) => chip.textContent?.trim() === "design",
    );
    expect(design?.getAttribute("aria-pressed")).toBe("true");
    flush(() =>
      fireEvent.click(view.container.querySelector<HTMLButtonElement>(".board-lanes__clear")!),
    );
    await waitFor(() =>
      expect(view.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    expect(view.container.querySelector(".task-filter__open")).toBeNull();
    expect(document.activeElement).toBe(
      view.container.querySelector(".board-lanes__filter-panel .chip"),
    );

    // Clearing from the summary itself works without opening the panel.
    const filtered = render(() => (
      <Harness tasks={rows} initialFilter={{ tags: ["review"], assignee: null }} />
    ));
    await waitFor(() =>
      expect(filtered.container.querySelector(".task-filter__open")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(filtered.container.querySelector<HTMLButtonElement>(".task-filter__clear")!),
    );
    await waitFor(() =>
      expect(filtered.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    expect(filtered.container.querySelector(".task-filter")).toBeNull();
    expect(document.activeElement).toBe(
      filtered.container.querySelector("[data-test-filter-trigger]"),
    );

    // The empty-result clear uses the same page-owned focus return.
    const noMatch = render(() => (
      <Harness tasks={rows} initialFilter={{ tags: [], assignee: "bot-gone" }} />
    ));
    const emptyClear = noMatch.container.querySelector<HTMLButtonElement>(".empty-state button");
    if (!emptyClear) throw new Error("no empty-result clear");
    flush(() => fireEvent.click(emptyClear));
    await waitFor(() =>
      expect(noMatch.container.querySelectorAll(".board-lanes__card")).toHaveLength(2),
    );
    expect(document.activeElement).toBe(
      noMatch.container.querySelector("[data-test-filter-trigger]"),
    );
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

  interface LaneBox {
    top: number;
    bottom: number;
    height?: number;
  }

  interface LayoutState {
    width: number;
    boxes: Record<string, LaneBox>;
  }

  const defaultBoxes = (): Record<string, LaneBox> => ({
    attention: { top: 0, bottom: 190 },
    doing: { top: 200, bottom: 370 },
    todo: { top: 380, bottom: 550 },
    done: { top: 560, bottom: 730 },
  });

  // The lane sections report their real scroll-relative geometry; the heading
  // reports only its measured height, as a browser does for a sticky title.
  function installLayout(state: LayoutState): () => void {
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    HTMLElement.prototype.getBoundingClientRect = function () {
      const rect = originalRect.call(this);
      if (this.classList?.contains("board-lanes")) {
        return { ...rect, width: state.width, height: 900, top: 0 } as DOMRect;
      }
      if (this.hasAttribute("data-test-scroll") || this.hasAttribute("data-test-page")) {
        return { ...rect, width: state.width, height: 400, top: 0 } as DOMRect;
      }
      if (this.classList?.contains("board-lanes__lane-title")) {
        const lane = this.closest<HTMLElement>("[data-lane]")?.dataset.lane ?? "";
        return {
          ...rect,
          top: state.boxes[lane]?.top ?? 0,
          height: state.boxes[lane]?.height ?? 52,
        } as DOMRect;
      }
      if (this.matches?.("[data-lane]")) {
        const lane = (this as HTMLElement).dataset.lane ?? "";
        const top = state.boxes[lane]?.top ?? 0;
        const bottom = state.boxes[lane]?.bottom ?? top;
        return { ...rect, top, bottom, height: bottom - top } as DOMRect;
      }
      return rect;
    };
    return () => {
      HTMLElement.prototype.getBoundingClientRect = originalRect;
    };
  }

  function headings(container: ParentNode): Map<string, HTMLElement> {
    return new Map(
      [...container.querySelectorAll<HTMLElement>(".board-lanes__lane-title")].map((heading) => [
        heading.closest<HTMLElement>("[data-lane]")?.dataset.lane ?? "",
        heading,
      ]),
    );
  }

  interface FrameHarness {
    flush: () => void;
    pending: () => number;
    restore: () => void;
  }

  function installFrames(): FrameHarness {
    let nextId = 0;
    const callbacks = new Map<number, FrameRequestCallback>();
    vi.stubGlobal("requestAnimationFrame", (callback: FrameRequestCallback) => {
      callbacks.set(++nextId, callback);
      return nextId;
    });
    vi.stubGlobal("cancelAnimationFrame", (id: number) => callbacks.delete(id));
    return {
      flush: () => {
        const current = [...callbacks.values()];
        callbacks.clear();
        for (const callback of current) callback(0);
      },
      pending: () => callbacks.size,
      restore: () => {
        callbacks.clear();
        vi.unstubAllGlobals();
      },
    };
  }

  function installScrollIntoView() {
    const original = HTMLElement.prototype.scrollIntoView;
    const mock = vi.fn();
    HTMLElement.prototype.scrollIntoView = mock;
    return {
      mock,
      restore: () => {
        if (original === undefined) {
          delete (HTMLElement.prototype as { scrollIntoView?: unknown }).scrollIntoView;
        } else {
          HTMLElement.prototype.scrollIntoView = original;
        }
      },
    };
  }

  function installScrollMetrics(scroller: HTMLElement): void {
    Object.defineProperty(scroller, "clientHeight", { configurable: true, value: 400 });
    Object.defineProperty(scroller, "scrollHeight", { configurable: true, value: 1000 });
  }

  const stackedRows = () => [
    task("attention-1", "blocked"),
    task("doing-1", "claimed"),
    task("todo-1", "ready"),
    task("done-1", "completed"),
  ];

  function currentLane(container: ParentNode): string | null {
    return (
      container
        .querySelector(".board-lanes__lane-title.is-current")
        ?.closest<HTMLElement>("[data-lane]")?.dataset.lane ?? null
    );
  }

  function jumpControl(container: ParentNode): HTMLButtonElement {
    const control = container.querySelector<HTMLButtonElement>(".board-lanes__jump-control");
    if (!control) throw new Error("no jump control");
    return control;
  }

  async function openJumpMenu(container: ParentNode): Promise<HTMLButtonElement> {
    const trigger = jumpControl(container);
    trigger.focus();
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    return trigger;
  }

  function chooseJump(lane: string): void {
    const item = document.querySelector<HTMLButtonElement>(`[data-lane-jump="${lane}"]`);
    if (!item) throw new Error(`no ${lane} jump row`);
    flush(() => fireEvent.click(item));
  }

  function dispatchScroll(container: ParentNode): void {
    container.querySelector("[data-test-scroll]")?.dispatchEvent(new Event("scroll"));
  }

  it("leaves every wide column title unmarked and marks the current group when stacked", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const layout: LayoutState = { width: 900, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    try {
      const view = render(() => <Harness tasks={stackedRows()} />);
      await waitFor(() =>
        expect(view.container.querySelectorAll(".board-lanes__lane-title")).toHaveLength(4),
      );

      // The four wide columns are read together: none claims to be the current
      // group, so no title is deepened or marked as the jump target.
      for (const title of view.container.querySelectorAll(".board-lanes__lane-title")) {
        expect(title.classList.contains("is-current")).toBe(false);
        expect(title.getAttribute("data-current")).not.toBe("true");
      }
      expect(view.container.querySelector(".board-lanes__jump-control")).toBeNull();

      // Stacking the same lanes restores exactly one current group and its mark.
      layout.width = 700;
      window.dispatchEvent(new Event("resize"));
      await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
      expect(view.container.querySelectorAll(".board-lanes__lane-title.is-current")).toHaveLength(
        1,
      );
      expect(
        view.container
          .querySelector('[data-lane="attention"] .board-lanes__lane-title')
          ?.getAttribute("data-current"),
      ).toBe("true");
      expect(
        view.container.querySelector('[data-lane="attention"] .board-lanes__jump-control'),
      ).toBeTruthy();

      // Widening again clears the mark instead of leaving the last narrow group
      // current in the four-column layout.
      layout.width = 900;
      window.dispatchEvent(new Event("resize"));
      await waitFor(() =>
        expect(view.container.querySelectorAll(".board-lanes__lane-title.is-current")).toHaveLength(
          0,
        ),
      );
      for (const title of view.container.querySelectorAll(".board-lanes__lane-title")) {
        expect(title.getAttribute("data-current")).not.toBe("true");
      }
    } finally {
      restoreLayout();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("lists the groups with counts and follows manual scroll without a stale highlight", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    try {
      const view = render(() => (
        <div data-test-page>
          <Harness tasks={stackedRows()} />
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

      // A manual scroll moves the current group and the jump control with it;
      // the incoming heading is pulled flush to the scroll port by its measured
      // distance so no card fragment shows above it.
      layout.boxes = {
        attention: { top: -180, bottom: 10 },
        doing: { top: 22, bottom: 170 },
        todo: { top: 182, bottom: 350 },
        done: { top: 362, bottom: 520 },
      };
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
      let titles = headings(view.container);
      expect(titles.get("doing")?.style.getPropertyValue("--board-lane-shift")).toBe("-22px");
      expect(titles.get("attention")?.style.getPropertyValue("--board-lane-shift")).toBe("");
      expect(view.container.querySelectorAll(".board-lanes__jump-control")).toHaveLength(1);

      // Just before the next group reaches the port, the pinned title holds its
      // place at the top instead of being clipped by the gap below it.
      layout.boxes = {
        attention: { top: -200, bottom: 48 },
        doing: { top: 60, bottom: 230 },
        todo: { top: 240, bottom: 400 },
        done: { top: 410, bottom: 560 },
      };
      view.container.querySelector("[data-test-scroll]")?.dispatchEvent(new Event("scroll"));
      await waitFor(() =>
        expect(
          view.container.querySelector(
            '[data-lane="attention"] .board-lanes__lane-title.is-current',
          ),
        ).toBeTruthy(),
      );
      titles = headings(view.container);
      expect(titles.get("attention")?.style.getPropertyValue("--board-lane-shift")).toBe("4px");
      expect(view.container.querySelectorAll(".board-lanes__jump-control")).toHaveLength(1);

      // Scrolling back up clears the earlier highlight rather than keeping it.
      layout.boxes = defaultBoxes();
      view.container.querySelector("[data-test-scroll]")?.dispatchEvent(new Event("scroll"));
      window.dispatchEvent(new Event("scroll"));
      await waitFor(() =>
        expect(
          view.container.querySelector(
            '[data-lane="attention"] .board-lanes__lane-title.is-current',
          ),
        ).toBeTruthy(),
      );
      await waitFor(() => {
        for (const heading of headings(view.container).values()) {
          expect(heading.style.getPropertyValue("--board-lane-shift")).toBe("");
        }
      });

      // The menu names every group with its Task count and marks the current
      // one, but choosing a row is covered by the smooth-jump tests below.
      const trigger = await openJumpMenu(view.container);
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
      expect(items[0]?.getAttribute("aria-current")).toBe("page");
      expect(items[0]?.querySelector('use[href$="i-check"]')).toBeTruthy();
      expect(trigger.isConnected).toBe(true);
    } finally {
      restoreLayout();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("keeps the trigger focused through intermediate smooth scroll, then focuses the stable target", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const frames = installFrames();
    const scrolling = installScrollIntoView();
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    try {
      const view = render(() => <Harness tasks={stackedRows()} />);
      frames.flush();
      flush();
      await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
      const scroller = view.container.querySelector<HTMLElement>("[data-test-scroll]");
      if (!scroller) throw new Error("no test scroller");
      installScrollMetrics(scroller);

      const trigger = await openJumpMenu(view.container);
      frames.flush();
      chooseJump("done");
      expect(scrolling.mock).toHaveBeenCalledWith({ block: "start", behavior: "smooth" });
      expect(currentLane(view.container)).toBe("attention");
      expect(document.activeElement).toBe(trigger);
      expect(view.container.querySelectorAll(".board-lanes__jump-control")).toHaveLength(1);

      // The browser is between groups: geometry and sticky shifts advance, but
      // the trigger that opened the menu must stay mounted and focused.
      layout.boxes = {
        attention: { top: -180, bottom: 10 },
        doing: { top: 22, bottom: 170 },
        todo: { top: 182, bottom: 350 },
        done: { top: 362, bottom: 520 },
      };
      dispatchScroll(view.container);
      frames.flush();
      flush();
      expect(currentLane(view.container)).toBe("attention");
      expect(document.activeElement).toBe(trigger);
      expect(view.container.querySelectorAll(".board-lanes__jump-control")).toHaveLength(1);

      // One stable frame is not enough: the final scroll event can precede the
      // last animation frame. The pending measurement supplies the next frame.
      layout.boxes = {
        attention: { top: -900, bottom: -22 },
        doing: { top: -10, bottom: 160 },
        todo: { top: 180, bottom: 390 },
        done: { top: 0, bottom: 170 },
      };
      dispatchScroll(view.container);
      frames.flush();
      flush();
      expect(currentLane(view.container)).toBe("attention");
      expect(document.activeElement).toBe(trigger);
      frames.flush();
      flush();
      await waitFor(() => expect(currentLane(view.container)).toBe("done"));
      await waitFor(() =>
        expect(document.activeElement).toBe(
          view.container.querySelector('[data-lane="done"] .board-lanes__jump-control'),
        ),
      );
    } finally {
      restoreLayout();
      scrolling.restore();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("lets a newer jump replace the pending token before the older target settles", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const frames = installFrames();
    const scrolling = installScrollIntoView();
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    try {
      const view = render(() => <Harness tasks={stackedRows()} />);
      frames.flush();
      flush();
      await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
      const scroller = view.container.querySelector<HTMLElement>("[data-test-scroll]");
      if (!scroller) throw new Error("no test scroller");
      installScrollMetrics(scroller);

      await openJumpMenu(view.container);
      frames.flush();
      chooseJump("doing");
      layout.boxes = {
        attention: { top: -180, bottom: 10 },
        doing: { top: 0, bottom: 170 },
        todo: { top: 182, bottom: 350 },
        done: { top: 362, bottom: 520 },
      };
      dispatchScroll(view.container);
      frames.flush();
      flush();
      expect(currentLane(view.container)).toBe("attention");

      // Keyboard/menu activation can choose again without a pointer press. The
      // second token wins; a frame left over from the first cannot commit it.
      await openJumpMenu(view.container);
      chooseJump("done");
      frames.flush();
      flush();
      expect(currentLane(view.container)).toBe("attention");
      expect(document.activeElement).toBe(jumpControl(view.container));

      layout.boxes = {
        attention: { top: -900, bottom: -22 },
        doing: { top: -10, bottom: 160 },
        todo: { top: 180, bottom: 390 },
        done: { top: 0, bottom: 170 },
      };
      dispatchScroll(view.container);
      frames.flush();
      frames.flush();
      flush();
      await waitFor(() => expect(currentLane(view.container)).toBe("done"));
      await waitFor(() =>
        expect(document.activeElement).toBe(
          view.container.querySelector('[data-lane="done"] .board-lanes__jump-control'),
        ),
      );
    } finally {
      restoreLayout();
      scrolling.restore();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("cancels a smooth jump for wheel input and does not steal an outside pointer focus", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const frames = installFrames();
    const scrolling = installScrollIntoView();
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    const outside = document.createElement("button");
    outside.textContent = "Outside";
    document.body.append(outside);
    try {
      const view = render(() => <Harness tasks={stackedRows()} />);
      frames.flush();
      flush();
      await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
      const scroller = view.container.querySelector<HTMLElement>("[data-test-scroll]");
      if (!scroller) throw new Error("no test scroller");
      installScrollMetrics(scroller);
      Object.defineProperty(scroller, "scrollTo", { configurable: true, value: vi.fn() });

      await openJumpMenu(view.container);
      frames.flush();
      chooseJump("done");
      layout.boxes = {
        attention: { top: -180, bottom: 10 },
        doing: { top: 22, bottom: 170 },
        todo: { top: 182, bottom: 350 },
        done: { top: 362, bottom: 520 },
      };
      dispatchScroll(view.container);
      frames.flush();
      flush();
      flush(() => fireEvent.wheel(document));
      expect(currentLane(view.container)).toBe("doing");
      await waitFor(() =>
        expect(document.activeElement).toBe(
          view.container.querySelector('[data-lane="doing"] .board-lanes__jump-control'),
        ),
      );

      await openJumpMenu(view.container);
      chooseJump("done");
      outside.focus();
      flush(() => fireEvent.pointerDown(document));
      expect(currentLane(view.container)).toBe("doing");
      expect(document.activeElement).toBe(outside);
    } finally {
      outside.remove();
      restoreLayout();
      scrolling.restore();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("cancels a pending smooth jump on pointer down when the window is the scroll host", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const frames = installFrames();
    const scrolling = installScrollIntoView();
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    const scrollTo = vi.fn();
    const originalScrollTo = Object.getOwnPropertyDescriptor(window, "scrollTo");
    const originalScrollX = Object.getOwnPropertyDescriptor(window, "scrollX");
    const originalScrollY = Object.getOwnPropertyDescriptor(window, "scrollY");
    Object.defineProperty(window, "scrollTo", {
      configurable: true,
      writable: true,
      value: scrollTo,
    });
    Object.defineProperty(window, "scrollX", { configurable: true, value: 120 });
    Object.defineProperty(window, "scrollY", { configurable: true, value: 360 });
    try {
      const rows = stackedRows();
      // No overflow-scrolling ancestor: the lanes scroll with the page, so the
      // scroll host resolves to the window.
      const view = render(() => (
        <div data-test-page>
          <BoardTaskLanes
            tasks={rows}
            titles={titlesFor(rows)}
            bots={[]}
            filter={noTaskFilter()}
            onFilterChange={() => {}}
            onOpen={() => {}}
          />
        </div>
      ));
      frames.flush();
      flush();
      await waitFor(() => expect(currentLane(view.container)).toBe("attention"));

      const trigger = await openJumpMenu(view.container);
      frames.flush();
      chooseJump("done");
      expect(scrolling.mock).toHaveBeenCalledWith({ block: "start", behavior: "smooth" });
      expect(frames.pending()).toBe(1);

      // The press stops the smooth scroll with a same-position instant scroll
      // on the window; top and left keep their own axis.
      flush(() => fireEvent.pointerDown(document));
      expect(scrollTo).toHaveBeenCalledTimes(1);
      expect(scrollTo).toHaveBeenCalledWith({ top: 360, left: 120, behavior: "auto" });

      // The pending jump is canceled by the press: the current group stays on
      // the lane actually in view and focus returns to its jump control, even
      // when the scheduled measurement runs.
      expect(currentLane(view.container)).toBe("attention");
      await waitFor(() =>
        expect(document.activeElement).toBe(
          view.container.querySelector('[data-lane="attention"] .board-lanes__jump-control'),
        ),
      );
      expect(document.activeElement).toBe(trigger);
      frames.flush();
      flush();
      expect(currentLane(view.container)).toBe("attention");
    } finally {
      restoreLayout();
      scrolling.restore();
      frames.restore();
      if (originalScrollTo) Object.defineProperty(window, "scrollTo", originalScrollTo);
      else delete (window as { scrollTo?: unknown }).scrollTo;
      if (originalScrollX) Object.defineProperty(window, "scrollX", originalScrollX);
      if (originalScrollY) Object.defineProperty(window, "scrollY", originalScrollY);
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("commits and focuses the target immediately for reduced motion", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(true),
    });
    const scrolling = installScrollIntoView();
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    try {
      const view = render(() => <Harness tasks={stackedRows()} />);
      await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
      await openJumpMenu(view.container);
      chooseJump("done");
      expect(scrolling.mock).toHaveBeenCalledWith({ block: "start", behavior: "auto" });
      await waitFor(() => expect(currentLane(view.container)).toBe("done"));
      await waitFor(() =>
        expect(document.activeElement).toBe(
          view.container.querySelector('[data-lane="done"] .board-lanes__jump-control'),
        ),
      );
    } finally {
      restoreLayout();
      scrolling.restore();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("commits the last target at scroll end even when its heading cannot reach the top", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const frames = installFrames();
    const scrolling = installScrollIntoView();
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    try {
      const view = render(() => <Harness tasks={stackedRows()} />);
      frames.flush();
      flush();
      await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
      const scroller = view.container.querySelector<HTMLElement>("[data-test-scroll]");
      if (!scroller) throw new Error("no test scroller");
      installScrollMetrics(scroller);
      scroller.scrollTop = 600;
      layout.boxes = {
        attention: { top: -900, bottom: -22 },
        doing: { top: -10, bottom: 160 },
        todo: { top: 180, bottom: 390 },
        done: { top: 403, bottom: 600 },
      };
      await openJumpMenu(view.container);
      frames.flush();
      chooseJump("done");
      dispatchScroll(view.container);
      frames.flush();
      flush();
      await waitFor(() => expect(currentLane(view.container)).toBe("done"));
      await waitFor(() =>
        expect(document.activeElement).toBe(
          view.container.querySelector('[data-lane="done"] .board-lanes__jump-control'),
        ),
      );
    } finally {
      restoreLayout();
      scrolling.restore();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("drops a pending jump when its target group becomes empty", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const frames = installFrames();
    const scrolling = installScrollIntoView();
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    try {
      const [rows, setRows] = createSignal(stackedRows());
      const view = render(() => <Harness tasks={rows} />);
      frames.flush();
      flush();
      await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
      const scroller = view.container.querySelector<HTMLElement>("[data-test-scroll]");
      if (!scroller) throw new Error("no test scroller");
      installScrollMetrics(scroller);
      await openJumpMenu(view.container);
      frames.flush();
      chooseJump("done");

      flush(() => setRows(stackedRows().slice(0, 3)));
      frames.flush();
      flush();
      expect(view.container.querySelector('[data-lane="done"]')).toBeNull();
      expect(currentLane(view.container)).toBe("attention");
      expect(document.activeElement).toBe(jumpControl(view.container));

      layout.boxes = {
        attention: { top: -180, bottom: 10 },
        doing: { top: 22, bottom: 170 },
        todo: { top: 182, bottom: 350 },
      };
      dispatchScroll(view.container);
      frames.flush();
      flush();
      expect(currentLane(view.container)).toBe("doing");
    } finally {
      restoreLayout();
      scrolling.restore();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("returns focus to the list when a pending jump loses its narrow layout", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const frames = installFrames();
    const scrolling = installScrollIntoView();
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    try {
      const view = render(() => <Harness tasks={stackedRows()} />);
      frames.flush();
      flush();
      await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
      await openJumpMenu(view.container);
      frames.flush();
      chooseJump("done");
      layout.width = 900;
      window.dispatchEvent(new Event("resize"));
      frames.flush();
      flush();
      expect(view.container.querySelector(".board-lanes__jump-control")).toBeNull();
      await waitFor(() =>
        expect(document.activeElement).toBe(view.container.querySelector(".board-lanes")),
      );
    } finally {
      restoreLayout();
      scrolling.restore();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("cancels the pending frame and listeners when the lanes unmount", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const frames = installFrames();
    const scrolling = installScrollIntoView();
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    const outside = document.createElement("button");
    outside.textContent = "Outside";
    document.body.append(outside);
    try {
      const view = render(() => <Harness tasks={stackedRows()} />);
      frames.flush();
      flush();
      await waitFor(() => expect(currentLane(view.container)).toBe("attention"));
      await openJumpMenu(view.container);
      frames.flush();
      chooseJump("done");
      expect(frames.pending()).toBe(1);
      outside.focus();
      view.unmount();
      expect(frames.pending()).toBe(0);
      fireEvent.wheel(document);
      fireEvent.pointerDown(document);
      dispatchScroll(document);
      window.dispatchEvent(new Event("resize"));
      frames.flush();
      expect(document.activeElement).toBe(outside);
    } finally {
      outside.remove();
      restoreLayout();
      scrolling.restore();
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
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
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
      layout.boxes = {
        attention: { top: -900, bottom: -22 },
        doing: { top: -10, bottom: 160 },
        todo: { top: 180, bottom: 390 },
        done: { top: 403, bottom: 600 },
      };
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
      restoreLayout();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("closes the jump menu when the content widens back into four columns", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    try {
      const rows = [
        task("attention-1", "blocked"),
        task("doing-1", "claimed"),
        task("todo-1", "ready"),
        task("done-1", "completed"),
      ];
      const view = render(() => <Harness tasks={rows} />);
      await waitFor(() =>
        expect(view.container.querySelector(".board-lanes__jump-control")).toBeTruthy(),
      );
      flush(() =>
        fireEvent.click(
          view.container.querySelector<HTMLButtonElement>(".board-lanes__jump-control")!,
        ),
      );
      await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());

      // Crossing the 880px content threshold removes the jump control; the
      // open menu anchored to it must close instead of pointing at nothing.
      layout.width = 900;
      window.dispatchEvent(new Event("resize"));
      await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
      await waitFor(() =>
        expect(view.container.querySelectorAll(".board-lanes__lane")).toHaveLength(4),
      );
      expect(view.container.querySelector(".board-lanes__jump-control")).toBeNull();
    } finally {
      restoreLayout();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });

  it("lets the last group's title leave with its rows instead of pinning over folded work", async () => {
    const originalMatch = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: narrowMatchMedia(false),
    });
    const layout: LayoutState = { width: 700, boxes: defaultBoxes() };
    const restoreLayout = installLayout(layout);
    try {
      const rows = [
        task("attention-1", "blocked"),
        task("doing-1", "claimed"),
        task("todo-1", "ready"),
        task("done-1", "completed"),
        task("canceled-1", "canceled"),
      ];
      const view = render(() => <Harness tasks={rows} />);
      await waitFor(() =>
        expect(view.container.querySelector(".board-lanes__jump-control")).toBeTruthy(),
      );
      // The Completed lane has almost scrolled out above the folded section;
      // with no group below it, its title must leave with the lane instead of
      // staying pinned over the folded summary.
      layout.boxes = {
        attention: { top: -900, bottom: -700 },
        doing: { top: -680, bottom: -500 },
        todo: { top: -480, bottom: -200 },
        done: { top: -180, bottom: 20 },
      };
      view.container.querySelector("[data-test-scroll]")?.dispatchEvent(new Event("scroll"));
      await waitFor(() =>
        expect(
          view.container.querySelector('[data-lane="done"] .board-lanes__lane-title.is-current'),
        ).toBeTruthy(),
      );
      expect(
        headings(view.container).get("done")?.style.getPropertyValue("--board-lane-shift"),
      ).toBe("");
    } finally {
      restoreLayout();
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: originalMatch,
      });
    }
  });
});
