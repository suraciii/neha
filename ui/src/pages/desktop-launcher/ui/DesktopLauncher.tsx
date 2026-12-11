import { createEffect, createSignal, onSettled, Show } from "solid-js";
import {
  launcherBridge,
  type RemoteAccessView,
  type SpaceEntry,
  spacesBridge,
  validSpaceUrl,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { watchSystemTheme } from "@/shared/lib/theme";
import Brand from "@/shared/ui/Brand";
import DesktopUpdateFooter from "@/shared/ui/DesktopUpdateFooter";
import HelpPopover from "@/shared/ui/HelpPopover";
import Icon from "@/shared/ui/Icon";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import SpaceList from "@/shared/ui/SpaceList";
import "./DesktopLauncher.css";
import RemoteAccessSection from "./RemoteAccessSection";

function hostLabel(origin: string): string {
  try {
    return new URL(origin).host;
  } catch {
    return origin;
  }
}

// The launcher a `neha:` window shows before a Space is on screen:
// - First run (no Spaces saved): a two-choice side-by-side split between
//   starting on this computer and connecting to an existing Space.
// - Returning run (Spaces saved): the Space list, an inline Add a Space form,
//   and a single quiet row opening the dedicated Remote Access view when a
//   Local Space exists.
// - Remote Access view (`?remote-access=1` or from the summary row): focused
//   configuration with progressive disclosure.
export default function DesktopLauncher() {
  const launcher = launcherBridge();
  const list = spacesBridge();

  const [spaces, setSpaces] = createSignal<SpaceEntry[]>([]);
  const [loaded, setLoaded] = createSignal(false);
  const [listError, setListError] = createSignal<string | null>(null);
  const [opening, setOpening] = createSignal<string | null>(null);

  const [adding, setAdding] = createSignal(false);
  const [remoteUrl, setRemoteUrl] = createSignal("");
  const [connecting, setConnecting] = createSignal(false);
  const [addError, setAddError] = createSignal<string | null>(null);

  const [starting, setStarting] = createSignal(false);
  const [localError, setLocalError] = createSignal<string | null>(null);

  const remoteAccessHighlighted = () =>
    new URLSearchParams(location.search).get("remote-access") === "1";
  const hasRemoteAccessBridge = () =>
    launcher?.remoteAccess !== undefined && launcher?.setRemoteAccess !== undefined;

  const [remoteViewOpen, setRemoteViewOpen] = createSignal(
    remoteAccessHighlighted() && hasRemoteAccessBridge(),
  );
  const [remoteSummary, setRemoteSummary] = createSignal<RemoteAccessView | null>(null);

  let addInput: HTMLInputElement | undefined;
  let addButton: HTMLButtonElement | undefined;
  let remoteNavRow: HTMLButtonElement | undefined;
  let welcomeTitle: HTMLHeadingElement | undefined;

  const available = () => launcher !== null || list !== null;
  const hasLocal = () => spaces().some((entry) => entry.kind === "local");
  const isFirstRun = () => available() && loaded() && listError() === null && spaces().length === 0;
  const canSubmitUrl = () => remoteUrl().trim() !== "";

  const remoteSummaryHost = () => {
    const summary = remoteSummary();
    if (!summary?.enabled) return "";
    const trimmed = summary.externalOrigin.trim();
    return trimmed ? hostLabel(trimmed) : "";
  };
  const remoteSummaryStatus = () => {
    const summary = remoteSummary();
    if (!summary?.enabled) return t("desktop.remoteAccess.statusOff");
    return remoteSummaryHost() || t("desktop.remoteAccess.statusOn");
  };

  async function loadRemoteSummary() {
    if (!launcher?.remoteAccess) return;
    try {
      setRemoteSummary(await launcher.remoteAccess());
    } catch {
      // Leave the summary row showing the quiet default if the shell cannot read it yet.
    }
  }

  async function load() {
    if (!list) {
      setLoaded(true);
      return;
    }
    setListError(null);
    try {
      const answer = await list.list();
      setSpaces(answer.spaces);
      if (answer.spaces.some((entry) => entry.kind === "local")) {
        void loadRemoteSummary();
      }
    } catch {
      setListError(t("spaces.list.failed"));
    } finally {
      setLoaded(true);
    }
  }

  onSettled(() => {
    const stopTheme = watchSystemTheme();
    const stopChanges = list?.onChanged(() => {
      void load();
    });
    // The native menu and tray change Remote Access even while this chooser is
    // the visible view, so its summary row follows every broadcast directly.
    const stopRemote = launcher?.onRemoteAccessChanged?.((next) => setRemoteSummary(next));
    void load();
    return () => {
      stopTheme();
      stopChanges?.();
      stopRemote?.();
    };
  });

  createEffect(
    () => adding(),
    (open, previous) => {
      if (open && !previous) addInput?.focus();
      if (!open && previous) queueMicrotask(() => addButton?.focus());
    },
  );

  function chooseLocal() {
    if (!launcher || hasLocal() || starting() || connecting() || opening() !== null) return;
    setLocalError(null);
    setStarting(true);
    void launcher
      .chooseLocal(true)
      .then((result) => {
        if (!result.ok) setLocalError(t("desktop.error.local"));
      })
      .catch(() => setLocalError(t("desktop.error.local")))
      .finally(() => setStarting(false));
  }

  async function openSpace(entry: SpaceEntry) {
    if (!list || opening() !== null) return;
    setListError(null);
    setOpening(entry.key);
    try {
      await list.open(entry.key);
    } catch {
      setListError(t("spaces.open.failed"));
    } finally {
      setOpening(null);
    }
  }

  function startAdd() {
    setAddError(null);
    setAdding(true);
  }

  function cancelAdd() {
    setRemoteUrl("");
    setAddError(null);
    setAdding(false);
  }

  async function connect(event: SubmitEvent) {
    event.preventDefault();
    if (connecting() || (!launcher && !list)) return;
    const value = remoteUrl().trim();
    if (!validSpaceUrl(value)) {
      setAddError(t("spaces.add.invalid"));
      return;
    }
    setAddError(null);
    setConnecting(true);
    try {
      const result = launcher ? await launcher.connectRemote(value) : await list?.add(value);
      if (result === undefined || !result.ok) {
        setAddError(result?.message ?? t("spaces.add.failed"));
        return;
      }
      setRemoteUrl("");
      setAdding(false);
      await load();
    } catch {
      setAddError(t("spaces.add.failed"));
    } finally {
      setConnecting(false);
    }
  }

  function closeRemoteView() {
    setRemoteViewOpen(false);
    if (remoteAccessHighlighted()) {
      history.replaceState({}, "", location.pathname);
    }
    queueMicrotask(() => {
      if (remoteNavRow?.isConnected) remoteNavRow.focus();
      else if (welcomeTitle?.isConnected) welcomeTitle.focus();
    });
  }

  return (
    <div class="launcher">
      <header class="launcher__head">
        <Brand />
        <LocaleSwitch />
      </header>

      <section class="launcher__body">
        <Show
          when={available()}
          fallback={
            <div class="launcher__card desktop__card">
              <h2>{t("desktop.spaces.title")}</h2>
              <p class="banner desktop__unavailable" role="status">
                {t("desktop.unavailable")}
              </p>
            </div>
          }
        >
          <Show
            when={remoteViewOpen() && hasRemoteAccessBridge() ? launcher : null}
            fallback={
              <Show when={loaded()}>
                <Show
                  when={isFirstRun()}
                  fallback={
                    <div class="launcher__card desktop__card">
                      <h2>{t("desktop.spaces.title")}</h2>

                      <Show when={list}>
                        <Show when={spaces().length > 0}>
                          <SpaceList
                            spaces={spaces()}
                            variant="full"
                            busy={opening()}
                            onOpen={(entry) => void openSpace(entry)}
                          />
                        </Show>

                        <Show when={listError()}>
                          <p class="banner banner--error desktop__list-error" role="alert">
                            {listError()}
                          </p>
                        </Show>

                        <Show
                          when={adding()}
                          fallback={
                            <div class="desktop__actions">
                              <button
                                ref={addButton}
                                class="btn btn--quiet btn--wide desktop__add"
                                type="button"
                                disabled={starting() || connecting() || opening() !== null}
                                onClick={startAdd}
                              >
                                <Icon name="plus" size="sm" />
                                {t("spaces.add.button")}
                              </button>
                              <Show when={launcher && !hasLocal()}>
                                <button
                                  class="btn btn--quiet btn--wide desktop__choice"
                                  type="button"
                                  disabled={starting() || connecting() || opening() !== null}
                                  onClick={chooseLocal}
                                >
                                  <Icon name="monitor" size="sm" />
                                  {starting() ? t("desktop.starting") : t("desktop.local.start")}
                                </button>
                              </Show>
                            </div>
                          }
                        >
                          <form
                            class="form desktop__add-form"
                            onSubmit={(event) => void connect(event)}
                          >
                            <label class="field">
                              <span class="field__label">{t("spaces.add.url")}</span>
                              <span class="desktop__remote">
                                <Icon name="link" size="sm" />
                                <input
                                  ref={addInput}
                                  class="input"
                                  name="space_url"
                                  inputmode="url"
                                  autocomplete="url"
                                  spellcheck={false}
                                  placeholder="https://space.example.com"
                                  value={remoteUrl()}
                                  onInput={(event) => {
                                    setRemoteUrl(event.currentTarget.value);
                                    setAddError(null);
                                  }}
                                />
                              </span>
                            </label>
                            <Show when={addError()}>
                              <p class="banner banner--error" role="alert">
                                {addError()}
                              </p>
                            </Show>
                            <div class="desktop__add-actions">
                              <button
                                class="btn btn--quiet"
                                type="button"
                                disabled={connecting()}
                                onClick={cancelAdd}
                              >
                                {t("common.cancel")}
                              </button>
                              <button
                                class="btn btn--primary"
                                type="submit"
                                disabled={connecting() || !canSubmitUrl()}
                              >
                                {connecting()
                                  ? t("spaces.add.connecting")
                                  : t("spaces.add.connect")}
                              </button>
                            </div>
                          </form>
                        </Show>
                      </Show>

                      <Show when={localError()}>
                        <p class="banner banner--error desktop__local-error" role="alert">
                          {localError()}
                        </p>
                      </Show>

                      <Show when={launcher && hasLocal() && hasRemoteAccessBridge()}>
                        <div class="desktop__settings-strip">
                          <button
                            ref={remoteNavRow}
                            class="desktop__nav-row"
                            type="button"
                            onClick={() => setRemoteViewOpen(true)}
                          >
                            <span class="desktop__nav-label">
                              <Icon name="globe" size="sm" />
                              <span>{t("desktop.remoteAccess.title")}</span>
                            </span>
                            <span class="desktop__nav-meta">
                              <span
                                class={`desktop__nav-status${remoteSummary()?.enabled ? " desktop__nav-status--on" : ""}${remoteSummaryHost() ? " desktop__nav-status--host" : ""}`}
                              >
                                {remoteSummaryStatus()}
                              </span>
                              <Icon name="chevron-right" size="sm" />
                            </span>
                          </button>
                        </div>
                      </Show>

                      <DesktopUpdateFooter />
                    </div>
                  }
                >
                  <div class="launcher__stage">
                    <h1 ref={welcomeTitle} tabindex="-1" class="launcher__welcome-title">
                      {t("desktop.welcome.title")}
                    </h1>

                    <div class="desktop__split">
                      <Show when={launcher}>
                        <div class="desktop__option-card">
                          <div class="desktop__option-head">
                            <span class="desktop__option-icon" aria-hidden="true">
                              <Icon name="monitor" size="md" />
                            </span>
                            <h2 class="desktop__option-title">{t("desktop.local.title")}</h2>
                            <HelpPopover
                              label={t("desktop.local.safetyLabel")}
                              title={t("desktop.local.safetyTitle")}
                              closeLabel={t("common.close")}
                              entries={[
                                {
                                  term: t("desktop.local.title"),
                                  detail: t("desktop.localComputer.text"),
                                },
                              ]}
                            />
                          </div>
                          <p class="desktop__option-desc">{t("desktop.local.desc")}</p>
                          <Show when={localError()}>
                            <p class="banner banner--error" role="alert">
                              {localError()}
                            </p>
                          </Show>
                          <div class="desktop__option-foot">
                            <button
                              class="btn btn--primary btn--wide desktop__choice"
                              type="button"
                              disabled={starting() || connecting() || opening() !== null}
                              onClick={chooseLocal}
                            >
                              {starting() ? t("desktop.starting") : t("desktop.local.start")}
                            </button>
                          </div>
                        </div>
                      </Show>

                      <Show when={launcher || list}>
                        <form
                          class="desktop__option-card"
                          onSubmit={(event) => void connect(event)}
                        >
                          <div class="desktop__option-head">
                            <span class="desktop__option-icon" aria-hidden="true">
                              <Icon name="globe" size="md" />
                            </span>
                            <h2 class="desktop__option-title">{t("desktop.remote.title")}</h2>
                          </div>
                          <p class="desktop__option-desc">{t("desktop.remote.desc")}</p>
                          <label class="field desktop__option-field">
                            <span class="field__label">{t("spaces.add.url")}</span>
                            <span class="desktop__remote">
                              <Icon name="link" size="sm" />
                              <input
                                ref={addInput}
                                class="input"
                                name="space_url"
                                inputmode="url"
                                autocomplete="url"
                                spellcheck={false}
                                placeholder="https://space.example.com"
                                value={remoteUrl()}
                                onInput={(event) => {
                                  setRemoteUrl(event.currentTarget.value);
                                  setAddError(null);
                                }}
                              />
                            </span>
                          </label>
                          <Show when={addError()}>
                            <p class="banner banner--error" role="alert">
                              {addError()}
                            </p>
                          </Show>
                          <div class="desktop__option-foot">
                            <button
                              class={`btn btn--wide ${canSubmitUrl() ? "btn--primary" : "btn--quiet"}`}
                              type="submit"
                              disabled={connecting() || starting() || !canSubmitUrl()}
                            >
                              {connecting() ? t("spaces.add.connecting") : t("spaces.add.connect")}
                            </button>
                          </div>
                        </form>
                      </Show>
                    </div>

                    <div class="launcher__foot">
                      <DesktopUpdateFooter />
                    </div>
                  </div>
                </Show>
              </Show>
            }
          >
            {(bridge) => (
              <div class="launcher__card desktop__card desktop__card--remote">
                <RemoteAccessSection
                  launcher={bridge()}
                  highlighted={remoteAccessHighlighted()}
                  onBack={closeRemoteView}
                  onStatusChange={setRemoteSummary}
                />
              </div>
            )}
          </Show>
        </Show>
      </section>
    </div>
  );
}
