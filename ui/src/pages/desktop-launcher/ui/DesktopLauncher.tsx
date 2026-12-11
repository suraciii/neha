import { createEffect, createSignal, onSettled, Show } from "solid-js";
import { launcherBridge, type SpaceEntry, spacesBridge, validSpaceUrl } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { watchSystemTheme } from "@/shared/lib/theme";
import Brand from "@/shared/ui/Brand";
import DesktopUpdateFooter from "@/shared/ui/DesktopUpdateFooter";
import Icon from "@/shared/ui/Icon";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import SpaceList from "@/shared/ui/SpaceList";
import "./DesktopLauncher.css";
import RemoteAccessSection from "./RemoteAccessSection";

// The launcher a `neha:` window shows before a Space is on screen: the Spaces
// this computer remembers, the way to add one, and the one Local Space this
// computer can start. A browser window holds neither bridge, so it reads the one
// quiet line that sends it to the desktop app.
export default function DesktopLauncher() {
  const launcher = launcherBridge();
  const list = spacesBridge();

  // The Spaces the shell remembers, once its list has answered.
  const [spaces, setSpaces] = createSignal<SpaceEntry[]>([]);
  const [loaded, setLoaded] = createSignal(false);
  const [listError, setListError] = createSignal<string | null>(null);
  const [opening, setOpening] = createSignal<string | null>(null);

  // Adding a Space: the field folds out from the list, and a first run has no
  // list to fold it out of, so it starts out. The override is where the User's
  // own choice lives.
  const [adding, setAdding] = createSignal<boolean | null>(null);
  const [remoteUrl, setRemoteUrl] = createSignal("");
  const [connecting, setConnecting] = createSignal(false);
  const [addError, setAddError] = createSignal<string | null>(null);

  // Starting the Local Space, and the consent the action may need.
  const [useLocalComputer, setUseLocalComputer] = createSignal(false);
  // Isolated Hosted Computers run in containers through the machine's local
  // Supervisor. Off by default: a machine with no container engine keeps a
  // Local Space that needs none.
  const [useIsolatedComputers, setUseIsolatedComputers] = createSignal(false);
  const [starting, setStarting] = createSignal(false);
  const [localError, setLocalError] = createSignal<string | null>(null);

  // A Local Space that is already saved changes its settings here instead of
  // through the one-time start action. A change applies on the next start, so
  // a running Space never moves a Computer between its Docker Workspace and
  // this computer's files.
  const [savedIsolated, setSavedIsolated] = createSignal(false);
  const [savedSettings, setSavedSettings] = createSignal(false);
  const [savingSettings, setSavingSettings] = createSignal(false);
  const [settingsError, setSettingsError] = createSignal<string | null>(null);

  let addInput: HTMLInputElement | undefined;

  const available = () => launcher !== null || list !== null;
  const hasLocal = () => spaces().some((entry) => entry.kind === "local");
  // A macOS or Windows Local Space starts no Hosted Computer, so its consent
  // says what turning the Local Computer on is for. A Linux Local Space keeps
  // its built-in Hosted Computer and needs no such note.
  const localComputerNote = () => launcher?.platform === "darwin" || launcher?.platform === "win32";
  // A first run has nothing to choose from, so the address field is already out.
  const addOpen = () => adding() ?? (loaded() && listError() === null && spaces().length === 0);
  // The shell's Remote Access menu entry opens this page with `?remote-access=1`
  // (desktop.html), and the section it names takes the view and the keyboard.
  const remoteAccessHighlighted = () =>
    new URLSearchParams(location.search).get("remote-access") === "1";
  const hint = () =>
    loaded() && spaces().length === 0 ? t("desktop.spaces.hint.empty") : t("desktop.spaces.hint");

  async function load() {
    if (!list) {
      setLoaded(true);
      return;
    }
    setListError(null);
    try {
      const answer = await list.list();
      setSpaces(answer.spaces);
    } catch {
      setListError(t("spaces.list.failed"));
    } finally {
      setLoaded(true);
    }
  }

  // Reads the saved Local Space's choices. An older shell without this bridge
  // keeps the section hidden rather than showing an unchecked guess.
  async function loadLocalSettings() {
    if (!launcher?.localSettings) return;
    try {
      const choices = await launcher.localSettings();
      setSavedIsolated(choices.isolatedComputers);
      setSavedSettings(true);
    } catch {
      setSavedSettings(false);
    }
  }

  async function setIsolatedComputers(enabled: boolean) {
    if (!launcher?.setIsolatedComputers) return;
    const previous = savedIsolated();
    setSavedIsolated(enabled);
    setSettingsError(null);
    setSavingSettings(true);
    try {
      const result = await launcher.setIsolatedComputers(enabled);
      if (!result.ok) throw new Error(result.message ?? "refused");
    } catch {
      setSavedIsolated(previous);
      setSettingsError(t("desktop.isolated.savedFailed"));
    } finally {
      setSavingSettings(false);
    }
  }

  // The launcher draws the same theme as the client, so a device change reaches
  // it while System is chosen.
  onSettled(() => {
    const stopTheme = watchSystemTheme();
    const stopChanges = list?.onChanged(() => {
      void load();
      void loadLocalSettings();
    });
    void load();
    void loadLocalSettings();
    return () => {
      stopTheme();
      stopChanges?.();
    };
  });

  // The field a first run opens is the field the reader types in.
  createEffect(
    () => addOpen(),
    (open, previous) => {
      if (open && !previous) addInput?.focus();
    },
  );

  function chooseLocal() {
    // A Local Space that is already saved is opened from the list; this action
    // only exists while there is none to open.
    if (!launcher || hasLocal() || starting() || connecting() || opening() !== null) return;
    setLocalError(null);
    setStarting(true);
    void launcher
      .chooseLocal(useLocalComputer(), useIsolatedComputers())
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
    // A field the page cannot read as an address never reaches the shell.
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

  return (
    <div class="launcher">
      {/* The standalone entry head is one line: the mark left, the language
          switch right, and no second bar above the card. */}
      <header class="launcher__head">
        <Brand />
        <LocaleSwitch />
      </header>

      <section class="launcher__body">
        <div class="launcher__card desktop__card">
          <h2>{t("desktop.spaces.title")}</h2>
          <p class="auth__hint">{hint()}</p>

          <Show
            when={available()}
            fallback={
              <p class="banner" role="status">
                {t("desktop.unavailable")}
              </p>
            }
          >
            <Show when={list}>
              <Show when={loaded() && spaces().length > 0}>
                <SpaceList
                  spaces={spaces()}
                  variant="full"
                  busy={opening()}
                  onOpen={(entry) => void openSpace(entry)}
                />
                <div class="desktop__divider">
                  <span>{t("desktop.or")}</span>
                </div>
              </Show>

              <Show
                when={addOpen()}
                fallback={
                  <button
                    class="btn btn--quiet btn--wide desktop__add"
                    type="button"
                    onClick={startAdd}
                  >
                    <Icon name="plus" size="sm" />
                    {t("spaces.add.button")}
                  </button>
                }
              >
                <form class="form desktop__add-form" onSubmit={(event) => void connect(event)}>
                  <label class="field">
                    <span class="field__label">{t("spaces.add.url")}</span>
                    <span class="desktop__remote">
                      <Icon name="link" size="sm" />
                      <input
                        class="input"
                        name="space_url"
                        inputmode="url"
                        autocomplete="url"
                        placeholder={t("spaces.add.placeholder")}
                        value={remoteUrl()}
                        ref={addInput}
                        onInput={(event) => setRemoteUrl(event.currentTarget.value)}
                      />
                    </span>
                    <span class="field__hint">{t("desktop.remote.hint")}</span>
                  </label>
                  <button
                    class="btn btn--primary btn--wide"
                    type="submit"
                    disabled={connecting() || remoteUrl().trim() === ""}
                  >
                    {connecting() ? t("spaces.add.connecting") : t("spaces.add.connect")}
                  </button>
                  <button
                    class="btn btn--quiet btn--wide"
                    type="button"
                    disabled={connecting()}
                    onClick={cancelAdd}
                  >
                    {t("common.cancel")}
                  </button>
                  <Show when={addError()}>
                    <p class="banner banner--error" role="alert">
                      {addError()}
                    </p>
                  </Show>
                </form>
              </Show>

              <Show when={listError()}>
                <p class="banner banner--error" role="alert">
                  {listError()}
                </p>
              </Show>
            </Show>

            {/* A Local Space that is already saved opens from the list; this
                action only shows while there is none, and only once the list
                has said so. */}
            <Show when={launcher && loaded() && !hasLocal()}>
              <div class="desktop__local">
                <button
                  class="desktop__choice"
                  type="button"
                  disabled={starting() || connecting() || opening() !== null}
                  onClick={chooseLocal}
                >
                  <span class="desktop__choice-icon">
                    <Icon name="monitor" size="md" />
                  </span>
                  <span class="desktop__choice-copy">
                    <span class="desktop__choice-title">{t("desktop.local.title")}</span>
                    <span class="desktop__choice-text">
                      {starting() ? t("desktop.starting") : t("desktop.thisComputer.text")}
                    </span>
                  </span>
                </button>
                {/* The consent is the Local Computer's own choice; the action
                    only shows while no Local Space has made it. */}
                <label class="desktop__consent">
                  <input
                    type="checkbox"
                    checked={useLocalComputer()}
                    onChange={(event) => setUseLocalComputer(event.currentTarget.checked)}
                  />
                  <span>
                    <span class="desktop__consent-title">{t("desktop.localComputer.title")}</span>
                    <span class="desktop__consent-text">{t("desktop.localComputer.text")}</span>
                    <Show when={localComputerNote()}>
                      <span class="desktop__consent-text desktop__consent-note">
                        {t("desktop.localComputer.hostedNote")}
                      </span>
                    </Show>
                  </span>
                </label>
                {/* Isolated Hosted Computers are a choice of their own: the
                    shell starts a local Supervisor only when this is on. */}
                <label class="desktop__consent">
                  <input
                    type="checkbox"
                    checked={useIsolatedComputers()}
                    onChange={(event) => setUseIsolatedComputers(event.currentTarget.checked)}
                  />
                  <span>
                    <span class="desktop__consent-title">{t("desktop.isolated.title")}</span>
                    <span class="desktop__consent-text">{t("desktop.isolated.text")}</span>
                  </span>
                </label>
                <Show when={localError()}>
                  <p class="banner banner--error" role="alert">
                    {localError()}
                  </p>
                </Show>
              </div>
            </Show>

            {/* A saved Local Space opens from the list, so its settings live
                here: either choice applies the next time it starts, and the
                Workspace files stay with the backend that holds them now. */}
            <Show when={launcher && loaded() && hasLocal() && savedSettings()}>
              <div class="desktop__saved">
                <span class="desktop__choice-copy">
                  <span class="desktop__choice-title">{t("desktop.isolated.savedTitle")}</span>
                  <span class="desktop__choice-text">{t("desktop.isolated.savedText")}</span>
                </span>
                <label class="desktop__consent">
                  <input
                    type="checkbox"
                    checked={savedIsolated()}
                    disabled={savingSettings() || launcher?.setIsolatedComputers === undefined}
                    onChange={(event) => void setIsolatedComputers(event.currentTarget.checked)}
                  />
                  <span>
                    <span class="desktop__consent-title">{t("desktop.isolated.title")}</span>
                    <span class="desktop__consent-text">{t("desktop.isolated.savedNote")}</span>
                  </span>
                </label>
                <Show when={settingsError()}>
                  <p class="banner banner--error" role="alert">
                    {settingsError()}
                  </p>
                </Show>
              </div>
            </Show>
          </Show>

          <Show when={launcher}>
            {(bridge) => (
              <RemoteAccessSection launcher={bridge()} highlighted={remoteAccessHighlighted()} />
            )}
          </Show>

          <p class="auth__fine">{t("desktop.fine")}</p>
          <DesktopUpdateFooter />
        </div>
      </section>
    </div>
  );
}
