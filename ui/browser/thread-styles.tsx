import { render } from "@solidjs/web";
import { setTheme as applyTheme } from "@/shared/lib/interaction";
import "@/shared/styles/base.css";
import "@/pages/chat/ui/chat/MessageTimeline.css";
import "@/pages/chat/ui/ThreadView.css";
import "@/shared/ui/Markdown/Markdown.css";
import "@/entities/file/ui/FileCard/FileCard.css";

function BotRef(props: { surface: string }) {
  return (
    <button
      type="button"
      class="md-ref md-ref--bot md-ref--bot-blue"
      data-sf8={`${props.surface}-bot`}
    >
      <span class="md-ref__icon" data-sf8={`${props.surface}-bot-icon`} aria-hidden="true" />
      <span class="md-ref__hash" data-sf8={`${props.surface}-bot-hash`} aria-hidden="true">
        #
      </span>
      Scout
    </button>
  );
}

function TopicRef(props: { surface: string }) {
  return (
    <button type="button" class="md-ref md-ref--topic" data-sf8={`${props.surface}-topic`}>
      <span class="md-ref__hash" aria-hidden="true">
        #
      </span>
      话题标题
    </button>
  );
}

function FileCardFixture(props: { surface: string }) {
  return (
    <a
      class="file-card"
      href="#sf8-file"
      download="report.txt"
      data-sf8={`${props.surface}-file-card`}
      style={{
        display: "inline-flex",
        "align-items": "center",
        gap: "6px",
        padding: "8px 10px",
      }}
    >
      <span class="file-card__icon" aria-hidden="true">
        F
      </span>
      <span class="file-card__text">
        <span class="file-card__name">report.txt</span>
      </span>
    </a>
  );
}

async function mount(): Promise<void> {
  const params = new URLSearchParams(window.location.search);
  const theme = params.get("theme") === "dark" ? "dark" : "light";
  applyTheme(theme);

  const root = document.getElementById("root");
  if (!root) throw new Error("missing #root");

  function Harness() {
    return (
      <main
        style={{
          padding: "var(--sp-4)",
          display: "grid",
          gap: "var(--sp-4)",
          "max-width": "720px",
          margin: "0 auto",
          background: "var(--bg)",
        }}
      >
        <section data-surface="sf8-ink">
          <div class="chat__bubble chat__bubble--user" data-sf8="ink-bubble">
            <div class="chat__text">
              <FileCardFixture surface="ink" />
            </div>
          </div>
        </section>

        <section data-surface="sf8-group">
          <div
            class="chat__stream chat__stream--group"
            style={{ padding: "0", overflow: "visible" }}
          >
            <article class="chat-row chat-row--user">
              <div class="chat__body">
                <div class="chat__bubble-row">
                  <div class="chat__bubble chat__bubble--user" data-sf8="group-bubble">
                    <div class="chat__text">
                      <BotRef surface="group" /> <TopicRef surface="group" />{" "}
                      <FileCardFixture surface="group" />
                    </div>
                  </div>
                </div>
              </div>
            </article>
          </div>
        </section>

        <section data-surface="sf8-thread">
          <div
            class="thread-view"
            data-sf8="thread-view"
            style={{ height: "auto", "min-height": "0", overflow: "visible" }}
          >
            <div class="chat__bubble chat__bubble--user" data-sf8="thread-bubble">
              <div class="chat__text">
                <BotRef surface="thread" /> <TopicRef surface="thread" />{" "}
                <FileCardFixture surface="thread" />
              </div>
            </div>
          </div>
        </section>
      </main>
    );
  }

  render(() => <Harness />, root);
  document.documentElement.dataset.stylesReady = "1";
}

void mount();
