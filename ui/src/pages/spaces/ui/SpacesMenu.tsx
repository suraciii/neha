import { createEffect, createSignal, onSettled, Show } from "solid-js";
import {
  desktopErrorMessage,
  launcherBridge,
  type RemoteLoginOutcome,
  type SpaceEntry,
  type SpacesPanelLayout,
  spacesBridge,
  validSpaceUrl,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { watchSystemTheme } from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Spinner from "@/shared/ui/Spinner";
import { DesktopUpdateFooter, SpaceList } from "@/widgets/space-switcher";
import "./SpacesMenu.css";
// The spaces entry bundle writes raw primitive classes through SpaceList and
// DesktopUpdateFooter, so it loads the Field sheet directly.
import "@/shared/ui/Field/Field.css";

function initialLayout(): SpacesPanelLayout | null {
  const params = new URLSearchParams(window.location.search);
  const x = Number(params.get("x"));
  const y = Number(params.get("y"));
  const width = Number(params.get("w"));
  const height = Number(params.get("h"));
  if (
    params.has("x") &&
    params.has("y") &&
    Number.isFinite(x) &&
    Number.isFinite(y) &&
    Number.isFinite(width) &&
    width > 0 &&
    Number.isFinite(height) &&
    height > 0
  ) {
    return { x, y, width, height };
  }
  return null;
}

// The picker the desktop shell shows over a Space's chip: every Space the shell
// remembers, with the two row actions, and the way to add one. It reads and
// changes the list through `window.nehaSpaces`; a window without that bridge is
// not the shell's picker, so the page says so and stops.
export default function SpacesMenu() {
  const api = spacesBridge();
  // A computer with no Local Space yet starts one from here, the same way the
  // launcher does, so a User who saved only Hosted Spaces can still add one.
  const launcher = launcherBridge();

  const [spaces, setSpaces] = createSignal<SpaceEntry[]>([]);
  const [panelLayout, setPanelLayout] = createSignal<SpacesPanelLayout | null>(initialLayout());
  const [loading, setLoading] = createSignal(false);
  const [listed, setListed] = createSignal(false);
  const [loadError, setLoadError] = createSignal<string | null>(null);
  const [root, setRoot] = createSignal<string | null>(null);

  // The row whose body is a field or a confirmation, and the Space on its way.
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [removing, setRemoving] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [rowError, setRowError] = createSignal<string | null>(null);

  // Adding a Space: the field folds out from one quiet line at the foot.
  const [adding, setAdding] = createSignal(false);
  const [url, setUrl] = createSignal("");
  const [addError, setAddError] = createSignal<string | null>(null);
  const [connecting, setConnecting] = createSignal(false);
  // A remote Space that needs a sign-in finishes it in the system browser;
  // the picker keeps the add form on screen while it waits.
  const [waiting, setWaiting] = createSignal<{ host: string } | null>(null);
  // One browser sign-in at a time: an older wait must not clear a newer one.
  let waitGeneration = 0;
  // Identifies the in-flight add request; closing the picker or cancelling it
  // invalidates late responses.
  let addGeneration = 0;
  const [startingLocal, setStartingLocal] = createSignal(false);
  const [syncing, setSyncing] = createSignal(false);
  const [syncNote, setSyncNote] = createSignal<string | null>(null);
  const [openingRoot, setOpeningRoot] = createSignal(false);

  // A Space that starts or stops waiting while the list is open changes the
  // number on its row; the shell says so, and the picker reads the list again.
  onSettled(() => {
    if (!api) return;
    const stopChanged = api.onChanged(() => void load());
    const stopLayout = api.onLayout?.((next) => setPanelLayout(next));
    return () => {
      stopChanged();
      stopLayout?.();
    };
  });

  let rootElement: HTMLDivElement | undefined;
  let addButton: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let addInput: HTMLInputElement | undefined;
  let cancelWaitButton: HTMLButtonElement | undefined;
  let backdropElement: HTMLDivElement | undefined;

  let lastCloseAt = Number.NEGATIVE_INFINITY;
  function close() {
    if (!api) return;
    const now = performance.now();
    // One press can deliver pointerdown, mousedown, and touchstart in separate
    // tasks; coalesce that burst without latching the picker closed forever.
    if (now - lastCloseAt < 50) return;
    lastCloseAt = now;
    addGeneration += 1;
    if (waiting() !== null) void cancelWaiting();
    api.close();
  }

  // The transparent backdrop is the only outside target; listen to every
  // press-start gesture so touch input that delivers only touchstart or
  // mousedown still dismisses the picker. A click is deliberately not a
  // dismissal trigger: a drag-select from a field inside the panel can release
  // on the backdrop.
  function dismissBackdrop(event: Event) {
    if (event.target === backdropElement) close();
  }

  async function load() {
    if (!api) return;
    // A later refresh keeps the rows on screen; only the first read waits.
    const first = !listed();
    if (first) setLoading(true);
    setLoadError(null);
    try {
      const answer = await api.list();
      setSpaces(answer.spaces);
      // A sync can record a deployment root while the picker is open, so the
      // foot follows the shell's current answer rather than the first one.
      try {
        const value = await api.hostedRoot?.();
        setRoot(value ?? null);
      } catch {
        setRoot(null);
      }
    } catch {
      setLoadError(t("spaces.list.failed"));
    } finally {
      setListed(true);
      if (first) setLoading(false);
    }
  }

  // The picker takes the focus when it opens: the first row, or the Add action
  // when the list is empty. It keeps that focus afterwards, so a change to the
  // list does not move the reader.
  let focused = false;
  createEffect(
    () => ({ listed: listed(), count: spaces().length, failed: loadError() !== null }),
    (state) => {
      if (focused || !state.listed) return;
      focused = true;
      if (state.failed) {
        closeButton?.focus();
        return;
      }
      const first = rootElement?.querySelector<HTMLButtonElement>(".spacelist__open");
      (first ?? addButton)?.focus();
    },
  );

  // The Add action folds the field out, and the field is where the reader types;
  // closing it gives the action its press back.
  createEffect(
    () => adding(),
    (open, previous) => {
      if (open) addInput?.focus();
      else if (previous) addButton?.focus();
    },
  );

  createEffect(
    () => waiting() !== null,
    (isWaiting) => {
      // The submit button the person just used leaves the screen; the one
      // control that still acts must take the focus.
      if (isWaiting) queueMicrotask(() => cancelWaitButton?.focus());
    },
  );

  // Escape closes the picker even from a field: a 320px panel leaves no other
  // way out for a reader without a pointer. A row in the middle of an edit
  // keeps the key for itself: the first press cancels the edit, and only the
  // next one leaves the window.
  onSettled(() => {
    const stopTheme = watchSystemTheme();
    void load();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      if (renaming() !== null) {
        setRenaming(null);
        return;
      }
      if (removing() !== null) {
        setRemoving(null);
        return;
      }
      if (waiting() !== null) {
        void cancelWaiting();
        return;
      }
      if (connecting()) {
        close();
        return;
      }
      if (adding()) {
        cancelAdd();
        return;
      }
      close();
    };
    document.addEventListener("keydown", onKeyDown);
    for (const gesture of ["pointerdown", "touchstart", "mousedown"] as const) {
      document.addEventListener(gesture, dismissBackdrop);
    }
    return () => {
      stopTheme();
      document.removeEventListener("keydown", onKeyDown);
      for (const gesture of ["pointerdown", "touchstart", "mousedown"] as const) {
        document.removeEventListener(gesture, dismissBackdrop);
      }
    };
  });

  async function open(entry: SpaceEntry) {
    setSyncNote(null);
    if (!api || busy() !== null) return;
    setBusy(entry.key);
    setRowError(null);
    setRenaming(null);
    setRemoving(null);
    try {
      await api.open(entry.key);
    } catch {
      setRowError(t("spaces.open.failed"));
    } finally {
      setBusy(null);
    }
  }

  async function rename(entry: SpaceEntry, label: string) {
    setSyncNote(null);
    if (!api) return;
    if (label === entry.label) {
      setRenaming(null);
      return;
    }
    setBusy(entry.key);
    setRowError(null);
    try {
      const result = await api.rename(entry.key, label);
      if (!result.ok) {
        setRowError(desktopErrorMessage(result, "spaces.rename.failed"));
        return;
      }
      setSpaces((known) =>
        known.map((space) => (space.key === entry.key ? { ...space, label } : space)),
      );
      setRenaming(null);
    } catch {
      setRowError(t("spaces.rename.failed"));
    } finally {
      setBusy(null);
    }
  }

  async function remove(entry: SpaceEntry) {
    setSyncNote(null);
    if (!api) return;
    setBusy(entry.key);
    setRowError(null);
    try {
      const result = await api.remove(entry.key);
      if (!result.ok) {
        setRowError(desktopErrorMessage(result, "spaces.remove.failed"));
        return;
      }
      setSpaces((known) => known.filter((space) => space.key !== entry.key));
      setRemoving(null);
    } catch {
      setRowError(t("spaces.remove.failed"));
    } finally {
      setBusy(null);
    }
  }

  async function sync() {
    if (!api || syncing()) return;
    setSyncing(true);
    setRowError(null);
    setSyncNote(null);
    try {
      const result = await api.sync();
      if (!result.ok) {
        setRowError(desktopErrorMessage(result, "spaces.sync.failed"));
        return;
      }
      await load();
      setSyncNote(result.changed ? t("spaces.sync.done") : t("spaces.sync.none"));
    } catch {
      setRowError(t("spaces.sync.failed"));
    } finally {
      setSyncing(false);
    }
  }

  async function chooseLocal() {
    setSyncNote(null);
    if (!launcher || startingLocal()) return;
    setStartingLocal(true);
    setRowError(null);
    try {
      const result = await launcher.chooseLocal();
      if (!result.ok) setRowError(desktopErrorMessage(result, "desktop.error.local"));
      else await load();
    } catch {
      setRowError(t("desktop.error.local"));
    } finally {
      setStartingLocal(false);
    }
  }

  async function openYourSpaces() {
    if (!api || openingRoot()) return;
    setOpeningRoot(true);
    setRowError(null);
    setSyncNote(null);
    try {
      const result = await api.openYourSpaces();
      if (result.ok === false) {
        setRowError(desktopErrorMessage(result, "spaces.add.yourSpacesFailed"));
      }
    } catch {
      setRowError(t("spaces.add.yourSpacesFailed"));
    } finally {
      setOpeningRoot(false);
    }
  }

  function startAdd() {
    setSyncNote(null);
    setAddError(null);
    setAdding(true);
  }

  function cancelAdd() {
    setUrl("");
    setAddError(null);
    setAdding(false);
  }

  /** Follows one browser approval until it lands, is refused, or is stopped. */
  async function watchRemoteLogin(generation: number) {
    const bridge = launcher;
    if (!bridge?.waitRemoteLogin) return;
    let outcome: RemoteLoginOutcome | undefined;
    try {
      outcome = await bridge.waitRemoteLogin();
    } catch {
      outcome = { status: "failed" };
    }
    // An approval closes the picker and opens the Space; nothing is left to show.
    if (outcome?.status === "approved") return;
    if (generation !== waitGeneration) return;
    setWaiting(null);
    if (outcome?.status === "cancelled" || outcome?.status === "idle") return;
    setAddError(
      outcome?.status === "expired"
        ? t("spaces.add.expired")
        : outcome?.status === "denied"
          ? t("spaces.add.denied")
          : t("spaces.add.failed"),
    );
    queueMicrotask(() => addInput?.focus());
  }

  async function cancelBrowserLogin() {
    try {
      await launcher?.cancelRemoteLogin?.();
    } catch {
      // The request expires on its own even when the shell cannot be told.
    }
  }

  async function cancelWaiting() {
    waitGeneration += 1;
    setWaiting(null);
    setAddError(null);
    await cancelBrowserLogin();
    queueMicrotask(() => addInput?.focus());
  }

  async function add(event: SubmitEvent) {
    event.preventDefault();
    if (!api || connecting() || waiting() !== null) return;
    const value = url().trim();
    // A field the page cannot read as an address never reaches the shell: the
    // error is the field's own line, and nothing is added.
    if (!validSpaceUrl(value)) {
      setAddError(t("spaces.add.invalid"));
      return;
    }
    setAddError(null);
    const generation = ++addGeneration;
    setConnecting(true);
    try {
      const result = await api.add(value);
      if (generation !== addGeneration) {
        // The picker closed while the shell was still probing the Space: stop
        // any browser sign-in it just opened instead of showing a hidden wait.
        if (result.waiting === true) await cancelBrowserLogin();
        return;
      }
      if (!result.ok) {
        if (result.waiting === true) {
          setWaiting({ host: result.host ?? "" });
          const generation = ++waitGeneration;
          void watchRemoteLogin(generation);
          return;
        }
        setAddError(desktopErrorMessage(result, "spaces.add.failed"));
        return;
      }
      setUrl("");
      setAdding(false);
      await load();
    } catch {
      if (generation === addGeneration) setAddError(t("spaces.add.failed"));
    } finally {
      setConnecting(false);
    }
  }

  const panelStyle = () => {
    const layout = panelLayout();
    if (!layout) return undefined;
    return {
      left: `${layout.x}px`,
      top: `${layout.y}px`,
      width: `${layout.width}px`,
      "max-height": `${layout.height}px`,
    };
  };

  return (
    <div
      class="spaces-backdrop"
      ref={(element) => {
        backdropElement = element;
      }}
    >
      <div class="spaces" ref={rootElement} style={panelStyle()}>
        <Show when={api} fallback={<p class="spaces__note">{t("desktop.unavailable")}</p>}>
          <header class="spaces__head">
            <h1 class="spaces__title">{t("spaces.title")}</h1>
            <IconButton
              icon="repeat"
              label={t("spaces.sync.action")}
              class="spaces__sync"
              loading={syncing()}
              onClick={() => void sync()}
            />
            <IconButton
              ref={(element) => {
                closeButton = element;
              }}
              icon="x"
              label={t("spaces.close")}
              class="spaces__close"
              onClick={close}
            />
          </header>

          <Show when={syncNote()}>
            <p class="spaces__note" role="status">
              {syncNote()}
            </p>
          </Show>
          <div class="spaces__body">
            <Show when={loadError()}>
              {(message) => (
                <Banner tone="error" class="spaces__error">
                  {message()}
                </Banner>
              )}
            </Show>
            <Show when={loading()}>
              <div class="spaces__loading" role="status">
                <Spinner size="sm" />
                <span>{t("common.loading")}</span>
              </div>
            </Show>
            <Show when={!loading() && spaces().length > 0}>
              <SpaceList
                spaces={spaces()}
                variant="compact"
                renaming={renaming()}
                removing={removing()}
                busy={busy()}
                onOpen={(entry) => void open(entry)}
                onStartRename={(entry) => {
                  setRemoving(null);
                  setRenaming(entry.key);
                }}
                onCancelRename={() => setRenaming(null)}
                onRename={(entry, label) => void rename(entry, label)}
                onStartRemove={(entry) => {
                  setRenaming(null);
                  setRemoving(entry.key);
                }}
                onCancelRemove={() => setRemoving(null)}
                onRemove={(entry) => void remove(entry)}
              />
            </Show>
            <Show when={!loading() && listed() && spaces().length === 0 && loadError() === null}>
              <p class="spaces__empty">{t("spaces.empty")}</p>
            </Show>
            <Show when={launcher && listed() && !spaces().some((space) => space.kind === "local")}>
              <button
                class="spaces__local"
                type="button"
                disabled={startingLocal()}
                onClick={() => void chooseLocal()}
              >
                <Icon name="monitor" size="sm" />
                <span class="spaces__local-copy">
                  <span class="spaces__local-title">{t("desktop.local.title")}</span>
                  <span class="spaces__local-text">
                    {startingLocal() ? t("desktop.starting") : t("desktop.thisComputer.text")}
                  </span>
                </span>
              </button>
            </Show>
            <Show when={rowError()}>
              {(message) => (
                <Banner tone="error" class="spaces__error">
                  {message()}
                </Banner>
              )}
            </Show>
            <div class="spaces__add">
              <Show
                when={adding()}
                fallback={
                  <button class="spaces__action" type="button" ref={addButton} onClick={startAdd}>
                    <Icon name="plus" />
                    {t("spaces.add.button")}
                  </button>
                }
              >
                <form
                  class="spaces__add-form"
                  aria-busy={waiting() !== null ? "true" : undefined}
                  onSubmit={(event) => void add(event)}
                >
                  <Field label={t("spaces.add.url")} hint={t("spaces.add.hint")}>
                    <Input
                      name="space_url"
                      type="text"
                      inputmode="url"
                      autocomplete="url"
                      placeholder={t("spaces.add.placeholder")}
                      value={url()}
                      ref={(element) => {
                        addInput = element;
                      }}
                      readonly={connecting() || waiting() !== null}
                      onInput={(event) => setUrl(event.currentTarget.value)}
                    />
                  </Field>
                  <Show when={waiting()}>
                    <p class="spaces__waiting" role="status">
                      {t("spaces.add.waiting")}
                    </p>
                    <Show when={(waiting()?.host ?? "") !== ""}>
                      <p class="spaces__waiting-host">{waiting()?.host}</p>
                    </Show>
                    <p class="spaces__waiting-hint">{t("spaces.add.waitingHint")}</p>
                  </Show>
                  <div class="spaces__add-actions">
                    <Show
                      when={waiting()}
                      fallback={
                        <>
                          <Button disabled={connecting()} onClick={cancelAdd}>
                            {t("common.cancel")}
                          </Button>
                          <Button
                            variant="primary"
                            type="submit"
                            disabled={connecting() || url().trim() === ""}
                          >
                            {connecting() ? t("spaces.add.connecting") : t("spaces.add.connect")}
                          </Button>
                        </>
                      }
                    >
                      <Button
                        ref={(element) => {
                          cancelWaitButton = element;
                        }}
                        onClick={() => void cancelWaiting()}
                      >
                        {t("common.cancel")}
                      </Button>
                    </Show>
                  </div>
                  <Show when={addError()}>
                    <Banner tone="error">{addError()}</Banner>
                  </Show>
                </form>
              </Show>
              <Show when={root()}>
                <button
                  class="spaces__action"
                  type="button"
                  disabled={openingRoot()}
                  onClick={() => void openYourSpaces()}
                >
                  <Icon name="grid" />
                  {t("spaces.add.yourSpaces")}
                </button>
              </Show>
            </div>
            <DesktopUpdateFooter />
          </div>
        </Show>
      </div>
    </div>
  );
}
