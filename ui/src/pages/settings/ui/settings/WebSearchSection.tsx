// The Web search setting: one switch that turns a Bot's web search and page
// reading on or off, and one row that names the saved search method and opens
// the dialog that changes it. It reads when the settings appear, reports a
// failed write without losing what is saved, and never blocks the rest of the
// Models page. The Space's settings and a reader's own settings share it.
import { createEffect, createMemo, createSignal, onCleanup, Show, untrack } from "solid-js";
import type {
  CommandArgs,
  Commands,
  StoredWebSearchConfig,
  WebSearchConfigView,
  WebSearchMode,
  WebSearchSettingsView,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import Banner from "@/shared/ui/Banner";
import Icon from "@/shared/ui/Icon";
import { LoadingState } from "@/shared/ui/Spinner";
import Switch from "@/shared/ui/Switch";
import type { SectionProps } from "./SectionProps";
import { createModelDialogState } from "./sectionState";
import WebSearchDialog from "./WebSearchDialog";
import { configSummary, EMPTY_CONFIG, rowSummary } from "./webSearchLabels";
import "./SettingsGroup.css";
import "./WebSearchSection.css";

export interface WebSearchSectionProps extends SectionProps {
  dialog?: ReturnType<typeof createModelDialogState>;
  // The scope this section edits: the Space's configuration or the caller's
  // own. The server's edit permission decides whether the controls show.
  scope: "space" | "personal";
  // From the Models workbench. Standalone fixtures may omit it, and the
  // section then stays out of the way instead of offering a dead control.
  commands?: Commands;
}

export default function WebSearchSection(props: WebSearchSectionProps) {
  const [status, setStatus] = createSignal<"idle" | "loading" | "ready" | "error">("idle");
  const [view, setView] = createSignal<WebSearchSettingsView | null>(null);
  const { open, setOpen } = untrack(() => props.dialog) ?? createModelDialogState();
  // The read row and the switch read the stored configuration. An edit commits
  // to this signal before the write leaves, so the switch shows what the reader
  // asked for while it is in flight, and the stored value returns if the write
  // is refused.
  const [pendingOn, setPendingOn] = createSignal<boolean | null>(null);
  // The mode a reader had before switching search off, so the switch returns to
  // that method instead of guessing. A reloaded page with a saved Off has no
  // memory of it and starts from Automatic.
  const [lastOnMode, setLastOnMode] = createSignal<WebSearchMode>("auto");
  const [writing, setWriting] = createSignal(false);
  const [writeError, setWriteError] = createSignal<string | null>(null);
  let generation = 0;

  // The stored configuration of this section's scope. The Space always has
  // one; a Personal scope without its own record reads as the default.
  const stored = (): WebSearchConfigView => {
    const current = view();
    if (current === null) return EMPTY_CONFIG;
    return props.scope === "personal" ? (current.personal ?? EMPTY_CONFIG) : current.space;
  };
  const editable = () => {
    const current = view();
    if (current === null) return false;
    return props.scope === "personal" ? current.can_edit_personal : current.can_edit_space;
  };
  // A Personal scope this Space does not offer reads as absent, which is the
  // difference between "nothing saved yet" and "not available here".
  const available = () => props.scope === "space" || view()?.personal !== undefined;
  const enabled = () => pendingOn() ?? stored().mode !== "off";

  async function load() {
    const commands = props.commands;
    if (!commands) return;
    const current = ++generation;
    setStatus("loading");
    try {
      const answer = await commands.command("web_search_get");
      if (current !== generation) return;
      setView(answer);
      const config = props.scope === "personal" ? answer.personal : answer.space;
      if (config !== undefined && config.mode !== "off") setLastOnMode(config.mode);
      setStatus("ready");
    } catch {
      if (current !== generation) return;
      setStatus("error");
    }
  }

  // A section shown for the first time reads its configuration once. The scope
  // components unmount when the reader leaves Models or switches scope, so this
  // is also the refresh after a return.
  let loaded = false;
  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown || loaded) return;
      loaded = true;
      void load();
    },
  );
  onCleanup(() => {
    generation += 1;
  });

  // The one switch write. Turning search off keeps the saved method's service,
  // SearXNG base URL, and sealed key: only the mode changes, so switching back
  // on returns to the method that was in use.
  async function toggle(next: boolean) {
    const commands = props.commands;
    if (!commands || writing() || !editable()) return;
    const config = stored();
    const mode: WebSearchMode = next ? lastOnMode() : "off";
    const request: StoredWebSearchConfig = {
      mode,
      provider: config.provider,
      ...(config.provider === "searxng" && config.base_url !== undefined
        ? { base_url: config.base_url }
        : {}),
    };
    const args = {
      config: request,
      clear_api_key: false,
    } satisfies CommandArgs<"space_web_search_set">;
    const current = ++generation;
    setPendingOn(next);
    setWriting(true);
    setWriteError(null);
    props.onNote(null);
    try {
      const answer =
        props.scope === "personal"
          ? await commands.command("personal_web_search_set", args)
          : await commands.command("space_web_search_set", args);
      if (current !== generation) return;
      setView(answer);
      setPendingOn(null);
      if (next) props.onNote("settings.webSearch.saved");
    } catch (error) {
      if (current !== generation) return;
      // The refused edit is written back: the row keeps showing what is saved,
      // and the reader may try again from the note.
      setPendingOn(null);
      setWriteError(messageFor(error));
    } finally {
      if (current === generation) setWriting(false);
    }
  }

  function saved(answer: WebSearchSettingsView) {
    setView(answer);
    setPendingOn(null);
    const config = props.scope === "personal" ? answer.personal : answer.space;
    if (config !== undefined && config.mode !== "off") setLastOnMode(config.mode);
  }

  const summary = () => rowSummary(stored());
  // The switch edits this scope. The server resolves the caller's Runs, which
  // can use a Personal override or the Deployment default instead.
  const sourceNote = createMemo(() => {
    const actual = view()?.effective;
    if (actual && pendingOn() === null) {
      const value = configSummary(actual);
      if (value !== configSummary(stored()))
        return t("settings.webSearch.effectiveDiffers", { value });
    }
    return enabled() ? null : t("settings.webSearch.off.note");
  });

  // Nothing to offer when the embedding surface has no command channel.
  const commands = props.commands;
  if (commands === undefined) return null;

  return (
    <div class="web-search">
      <Show when={status() === "error" && view() === null}>
        <Banner
          tone="error"
          retryLabel={t("common.retry")}
          retryDisabled={status() === "loading"}
          onRetry={() => void load()}
        >
          {t("settings.webSearch.loadFailed")}
        </Banner>
      </Show>
      <Show when={status() === "loading" && view() === null}>
        <LoadingState class="rows__empty" label={t("common.loading")} />
      </Show>
      <Show when={view() !== null && !available()}>
        <p class="panel__note">{t("settings.webSearch.personalUnavailable")}</p>
      </Show>
      <Show when={view() !== null && available()}>
        <div class="web-search__row">
          <span class="web-search__icon" aria-hidden="true">
            <Icon name="globe" size="md" />
          </span>
          <span class="web-search__label">
            {t("settings.webSearch.title")}
            <span class="web-search__scope">
              {props.scope === "personal"
                ? t("settings.webSearch.scope.personal")
                : t("settings.webSearch.scope.space")}
            </span>
          </span>
          <Show
            when={editable()}
            fallback={
              <Show when={!enabled()}>
                <span class="web-search__value">{summary()}</span>
              </Show>
            }
          >
            <Switch
              name={`web_search_enabled_${props.scope}`}
              checked={enabled()}
              disabled={writing()}
              ariaLabel={t("settings.webSearch.title")}
              ariaDescribedBy={sourceNote() ? `web-search-source-${props.scope}` : undefined}
              onChange={(next) => void toggle(next)}
            />
          </Show>
        </div>
        <Show when={enabled()}>
          <Show
            when={editable()}
            fallback={
              <p class="web-search__method">
                <span>{t("settings.webSearch.mode")}</span>
                <span class="web-search__method-value" data-web-search-summary={props.scope}>
                  {summary()}
                </span>
              </p>
            }
          >
            <button
              type="button"
              class="web-search__method web-search__method--action"
              aria-label={t("settings.webSearch.configure")}
              aria-haspopup="dialog"
              aria-expanded={open() ? "true" : "false"}
              onClick={() => setOpen(true)}
            >
              <span>{t("settings.webSearch.mode")}</span>
              <span class="web-search__method-value" data-web-search-summary={props.scope}>
                <span>{summary()}</span>
                <Icon name="chevron-right" size="sm" />
              </span>
            </button>
          </Show>
        </Show>
        <Show when={sourceNote()}>
          <p class="web-search__note" id={`web-search-source-${props.scope}`}>
            {sourceNote()}
          </p>
        </Show>
        <Show when={!editable()}>
          <p class="web-search__note">
            {props.scope === "personal"
              ? t("settings.webSearch.personalReadOnly")
              : t("settings.webSearch.readOnly")}
          </p>
        </Show>
        <Show when={writeError()}>
          {(why) => (
            <Banner
              tone="error"
              retryLabel={t("common.retry")}
              retryDisabled={writing()}
              onRetry={() => void toggle(!enabled())}
            >
              {why()}
            </Banner>
          )}
        </Show>
      </Show>
      <Show when={open() ? view() : null}>
        {(current) => (
          <WebSearchDialog
            scope={props.scope}
            view={current()}
            commands={commands}
            onClose={() => setOpen(false)}
            onSaved={saved}
            onNote={props.onNote}
          />
        )}
      </Show>
    </div>
  );
}
