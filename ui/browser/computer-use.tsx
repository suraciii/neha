import { render } from "@solidjs/web";
import ActivityCard, { WindowPreviewLightbox } from "@/pages/chat/ui/ActivityCard";
import type { RunActivity, ToolAction, WindowPreviewView } from "@/shared/api";
import { type Locale, loadAllCatalogs, setLocale } from "@/shared/i18n";
import { closeShortcutLayer, setTheme } from "@/shared/lib/interaction";
import ControlRequestCard from "@/widgets/answer-cards/ui/ControlRequestCard";
import "@/shared/styles/base.css";
import "@/app/styles.css";
import "./computer-use.css";

const params = new URLSearchParams(window.location.search);
const lang: Locale = params.get("lang") === "zh-CN" ? "zh-CN" : "en-US";
const theme = params.get("theme") === "dark" ? "dark" : "light";
await loadAllCatalogs("en-US");
await loadAllCatalogs("zh-CN");
setLocale(lang);
setTheme(theme);

// The real app shell owns Escape through the shortcut layer; the fixture mounts
// the same layer dispatcher so the lightbox can be closed the way a reader
// closes it in the app.
document.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && !event.metaKey && !event.ctrlKey && !event.altKey) {
    if (closeShortcutLayer()) event.preventDefault();
  }
});

const previews: WindowPreviewView[] = [
  {
    id: "w1",
    app_name: "Notes",
    window_title: "Release notes",
    state: "observing",
    updated_at: "2026-01-01T00:00:03.000Z",
  },
  {
    id: "w2",
    app_name: "Chrome",
    window_title: "Inbox — Work",
    state: "acted",
    updated_at: "2026-01-01T00:00:02.000Z",
  },
];

const singlePreview: WindowPreviewView[] = [previews[0]];

const chipPreviews: WindowPreviewView[] = [
  {
    app_name: "Finder",
    window_title: "Downloads",
    state: "observing",
    updated_at: "2026-01-01T00:00:01.000Z",
  },
];

function runningAction(): ToolAction {
  return {
    action: "a1",
    step: 1,
    tool: "app_act",
    server: null,
    computer: "l1",
    status: "running",
    error: null,
    image: null,
    summary: "Notes · click → type",
  };
}

function userActiveAction(): ToolAction {
  return {
    action: "a2",
    step: 1,
    tool: "app_act",
    server: null,
    computer: "l1",
    status: "failed",
    error: "Completed 1/2 actions; action 1 (click) failed: USER_ACTIVE: the user is using Notes",
    image: null,
    summary: "Notes · click → type",
  };
}

function activity(overrides: Partial<RunActivity> = {}): RunActivity {
  return {
    run: "r1",
    bot: "b1",
    step: 1,
    actions: [runningAction()],
    plan: [],
    files: [],
    error: null,
    usage: null,
    ...overrides,
  };
}

function App() {
  return (
    <main class="fixture">
      <section class="fixture__case" data-case="previews">
        <ActivityCard
          activity={activity({ windowPreviews: previews })}
          expanded={false}
          onExpandChange={() => {}}
          botName="Scout"
          files={{}}
          failed={false}
          stopped={false}
          jobline
          onOpenRun={() => {}}
        />
      </section>
      <section class="fixture__case" data-case="single-preview">
        <ActivityCard
          activity={activity({ windowPreviews: singlePreview })}
          expanded={false}
          onExpandChange={() => {}}
          botName="Scout"
          files={{}}
          failed={false}
          stopped={false}
          jobline
          onOpenRun={() => {}}
        />
      </section>
      <section class="fixture__case" data-case="chip">
        <ActivityCard
          activity={activity({ windowPreviews: chipPreviews })}
          expanded={false}
          onExpandChange={() => {}}
          botName="Scout"
          files={{}}
          failed={false}
          stopped={false}
          jobline
          onOpenRun={() => {}}
        />
      </section>
      <section class="fixture__case" data-case="user-active">
        <ActivityCard
          activity={activity({ actions: [userActiveAction()], windowPreviews: previews })}
          expanded={false}
          onExpandChange={() => {}}
          botName="Scout"
          files={{}}
          failed={false}
          stopped={false}
          jobline
          onOpenRun={() => {}}
        />
      </section>
      <section class="fixture__case" data-case="control-local">
        <ControlRequestCard
          botName="Scout"
          text="Open Notes and sign in to the work account, then press Continue."
          accepted={false}
          pending={false}
          canControl={false}
          localAssistance
          onDecide={() => {}}
        />
      </section>
      <section class="fixture__case" data-case="control-hosted">
        <ControlRequestCard
          botName="Scout"
          text="Take the screen to finish signing in."
          accepted={false}
          pending={false}
          canControl
          onDecide={() => {}}
        />
      </section>
      <WindowPreviewLightbox />
    </main>
  );
}

const root = document.getElementById("root");
if (!root) throw new Error("the fixture needs a root element");
render(() => <App />, root);
