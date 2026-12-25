import { render } from "@solidjs/web";
import { createSignal, Show } from "solid-js";
import AllTasksView from "@/pages/boards/ui/AllTasksView";
import BoardView from "@/pages/boards/ui/BoardView";
import type {
  Account,
  BoardView as BoardRecord,
  Bot,
  Commands,
  TaskView,
  ThreadSummary,
} from "@/shared/api";
import { setLocale as applyLocale, type Locale, loadAllCatalogs } from "@/shared/i18n";
import { setTheme as applyTheme } from "@/shared/lib/interaction";
import "@/shared/styles/base.css";
import "@/app/styles.css";
import "./board-lanes.css";

type Scenario = "mixed" | "single" | "only-canceled";
type View = "board" | "all";
type Theme = "light" | "dark";

interface CommandRecord {
  name: string;
  args: Record<string, unknown>;
}

interface BoardGateApi {
  ready: boolean;
  setView: (view: View) => void;
  setScenario: (scenario: Scenario) => void;
  setLocale: (locale: Locale) => void;
  setTheme: (theme: Theme) => void;
  snapshot: () => { commands: CommandRecord[]; unknownCommands: string[] };
}

declare global {
  interface Window {
    __boardGate?: BoardGateApi;
  }
}

function queryValue(name: string): string | null {
  return new URLSearchParams(window.location.search).get(name);
}

const initialView: View = queryValue("view") === "all" ? "all" : "board";
const initialScenario: Scenario =
  queryValue("scenario") === "single"
    ? "single"
    : queryValue("scenario") === "only-canceled"
      ? "only-canceled"
      : "mixed";
const initialLocale: Locale = queryValue("lang") === "zh-CN" ? "zh-CN" : "en-US";
const initialTheme: Theme = queryValue("theme") === "dark" ? "dark" : "light";

await loadAllCatalogs("en-US");
await loadAllCatalogs("zh-CN");
applyLocale(initialLocale);
applyTheme(initialTheme);

const [view, setView] = createSignal<View>(initialView);
const [scenario, setScenario] = createSignal<Scenario>(initialScenario);
const [revision, setRevision] = createSignal(0);
const [openings, setOpenings] = createSignal(0);
const commandLog: CommandRecord[] = [];
const unknownCommands: string[] = [];

const account: Account = {
  id: "account-1",
  display_name: "Gate Reader",
  is_admin: true,
  role: "owner",
};

const zeroUsage = {
  uncached_input: 0,
  cache_read: 0,
  cache_write: 0,
  output: 0,
  reasoning: 0,
};

const bot: Bot = {
  id: "bot-1",
  owner: account.id,
  access: { kind: "owner_only" },
  manage_bots: false,
  name: "Lane Assistant",
  computer: "computer-1",
  chat: "chat-1",
  created: "2026-01-01T00:00:00Z",
  full_access: false,
  grants: [],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  skills: [],
  mcps: [],
  response_mode: "mentions",
  usage: {
    total: zeroUsage,
    last_7_days: zeroUsage,
    last_30_days: zeroUsage,
    since: null,
    total_cost_micro_usd: 0,
    last_7_days_cost_micro_usd: 0,
    last_30_days_cost_micro_usd: 0,
    cache_savings_micro_usd: 0,
  },
};

const board: BoardRecord = {
  board: "board-1",
  owner: account.id,
  name: "Browser Gate Board",
  description: "Deterministic Board lanes fixture",
  claimants: [bot.id],
  tags: ["gate"],
  created: "2026-01-01T00:00:00Z",
  standalone: true,
  members: [],
  archived: false,
};

const taskTitles = new Map<string, string>();

function makeTask(id: string, state: TaskView["state"], title: string, index: number): TaskView {
  const thread = `thread-${id}`;
  taskTitles.set(`task-${id}`, title);
  return {
    task: `task-${id}`,
    group: board.board,
    root_message: thread,
    thread,
    owner: account.id,
    assignee: bot.id,
    tags: index % 2 === 0 ? ["gate"] : ["review"],
    needs: [],
    state,
    active_run: state === "claimed" ? `run-${id}` : null,
    claimed_by: state === "claimed" ? bot.id : null,
    created: "2026-01-01T00:00:00Z",
    changed_seq: String(index + 1),
  };
}

const activeTasks = [
  makeTask("attention-1", "failed", "Review the launch checklist and unresolved failures", 1),
  makeTask("attention-2", "blocked", "Resolve the staging credential prompt", 2),
  makeTask("doing-1", "claimed", "Implement the board lane navigation", 3),
  makeTask("doing-2", "claimed", "Verify keyboard focus after jumping", 4),
  makeTask("todo-1", "ready", "Draft the release announcement", 5),
  makeTask("todo-2", "waiting", "Collect the final screenshots", 6),
  makeTask("done-1", "completed", "Ship the first browser pass", 7),
];

const canceledTasks = Array.from({ length: 36 }, (_, index) => {
  const number = String(index + 1).padStart(2, "0");
  return makeTask(
    `canceled-${number}`,
    "canceled",
    `Canceled item ${number}: a long completed investigation with enough detail to exercise the folded list`,
    100 + index,
  );
});

const mixedTasks = [...activeTasks, ...canceledTasks];
const singleTasks = [
  makeTask("single-1", "ready", "The only active group starts here", 201),
  makeTask("single-2", "waiting", "A second row keeps the static bar honest", 202),
  makeTask("single-3", "ready", "A third row finishes the quiet list", 203),
];
const onlyCanceledTasks = canceledTasks.slice(0, 4);

function tasksForScenario(): TaskView[] {
  if (scenario() === "single") return singleTasks;
  if (scenario() === "only-canceled") return onlyCanceledTasks;
  return mixedTasks;
}

function taskTitle(task: TaskView): string {
  return taskTitles.get(task.task) ?? task.task;
}

function summariesFor(tasks: TaskView[]): ThreadSummary[] {
  return tasks.map((task) => ({
    thread: {
      id: task.thread,
      chat: task.group,
      author: { kind: "user", id: account.id },
      preview: taskTitle(task),
      card: null,
      file: null,
      created: task.created,
      created_seq: task.changed_seq,
      reply_count: 0,
      latest: null,
      participants: [{ kind: "user", id: account.id }],
      last_activity: task.created,
      last_activity_seq: task.changed_seq,
    },
    status: "idle",
    background: [],
  }));
}

// The pages keep their real read paths. Only the transport is replaced; an
// unfamiliar command is recorded and rejected so a future page read cannot
// quietly render an empty fixture and make the geometry pass by accident.
const commands = {
  command: async (name: string, args: Record<string, unknown> = {}) => {
    commandLog.push({ name, args });
    switch (name) {
      case "board_show":
        return board;
      case "task_list":
        return tasksForScenario();
      case "group_threads_list": {
        const group = typeof args.group === "string" ? args.group : null;
        return summariesFor(
          tasksForScenario().filter((task) => group === null || task.group === group),
        );
      }
      case "file_list":
        return [];
      case "conversation_read":
        return { messages: [], next: null };
      case "background_process_list":
        return { sessions: [] };
      default:
        unknownCommands.push(name);
        throw new Error(`Unknown fixture command: ${name}`);
    }
  },
  supportsBackgroundProcesses: () => true,
  connectionRevision: () => 0,
  onBackgroundProcessesChanged: null,
} as unknown as Commands;

const noop = () => {};

const root = document.getElementById("root");
if (!root) throw new Error("Board lanes fixture root is missing");

render(
  () => (
    <div class="app app--detail">
      <main class="main">
        <Show when={view() === "board"}>
          <BoardView
            boardId={board.board}
            focus={null}
            account={account}
            soloLocal
            boards={[board]}
            groups={[]}
            users={[]}
            bots={[bot]}
            computers={[]}
            attention={[]}
            commands={commands}
            events={revision}
            openings={openings()}
            pageEvents={0}
            notificationMuted={() => false}
            notificationBusy={() => false}
            onNotificationMute={async () => true}
            refreshBoards={async () => true}
            onBack={noop}
            onNavigate={noop}
            onOpenBoard={noop}
            onOpenTask={noop}
          />
        </Show>
        <Show when={view() === "all"}>
          <AllTasksView
            account={account}
            boards={[board]}
            archivedBoards={[]}
            groups={[]}
            users={[]}
            bots={[bot]}
            commands={commands}
            attention={() => []}
            events={revision}
            openings={openings}
            onOpenTask={noop}
            onOpenBoard={noop}
            onManageBoards={noop}
            onBack={noop}
            soloLocal
          />
        </Show>
      </main>
    </div>
  ),
  root,
);

window.__boardGate = {
  ready: false,
  setView(next) {
    setView(next);
    setRevision((value) => value + 1);
    setOpenings((value) => value + 1);
  },
  setScenario(next) {
    setScenario(next);
    setRevision((value) => value + 1);
    setOpenings((value) => value + 1);
  },
  setLocale: applyLocale,
  setTheme: applyTheme,
  snapshot: () => ({
    commands: commandLog.map((entry) => ({ ...entry, args: { ...entry.args } })),
    unknownCommands: [...unknownCommands],
  }),
};

requestAnimationFrame(() => {
  if (window.__boardGate) window.__boardGate.ready = true;
});
