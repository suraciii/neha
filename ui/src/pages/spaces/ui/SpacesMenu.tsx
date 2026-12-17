import { createEffect, createSignal, onSettled, Show } from "solid-js";
import {
  launcherBridge,
  type SpaceEntry,
  type SpacesPanelLayout,
  spacesBridge,
  validSpaceUrl,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { watchSystemTheme } from "@/shared/lib/theme";
import DesktopUpdateFooter from "@/shared/ui/DesktopUpdateFooter";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import SpaceList from "@/shared/ui/SpaceList";
import "./SpacesMenu.css";
// The spaces entry bundle writes raw primitive classes on its own markup and
// through SpaceList/DesktopUpdateFooter, so it loads the sheets directly.
import "@/shared/ui/Field/Field.css";
import "@/shared/ui/Switch/Switch.css";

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

  function close() {
    api?.close();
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
      if (adding()) {
        cancelAdd();
        return;
      }
      close();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => {
      stopTheme();
      document.removeEventListener("keydown", onKeyDown);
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
        setRowError(result.message ?? t("spaces.rename.failed"));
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
        setRowError(result.message ?? t("spaces.remove.failed"));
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
        setRowError(result.message ?? t("spaces.sync.failed"));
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
      if (!result.ok) setRowError(result.message ?? t("desktop.error.local"));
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
        setRowError(result.message || t("spaces.add.yourSpacesFailed"));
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

  async function add(event: SubmitEvent) {
    event.preventDefault();
    if (!api || connecting()) return;
    const value = url().trim();
    // A field the page cannot read as an address never reaches the shell: the
    // error is the field's own line, and nothing is added.
    if (!validSpaceUrl(value)) {
      setAddError(t("spaces.add.invalid"));
      return;
    }
    setAddError(null);
    setConnecting(true);
    try {
      const result = await api.add(value);
      if (!result.ok) {
        setAddError(result.message ?? t("spaces.add.failed"));
        return;
      }
      setUrl("");
      setAdding(false);
      await load();
    } catch {
      setAddError(t("spaces.add.failed"));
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
      onPointerDown={(event) => {
        if (event.target === event.currentTarget) close();
      }}
    >
      <div class="spaces" ref={rootElement} style={panelStyle()}>
        <Show when={api} fallback={<p class="spaces__note">{t("desktop.unavailable")}</p>}>
          <header class="spaces__head">
            <h1 class="spaces__title">{t("spaces.title")}</h1>
            <button
              class="btn btn--ghost spaces__sync"
              type="button"
              disabled={syncing()}
              onClick={() => void sync()}
            >
              <Icon name="repeat" size="sm" />
              {syncing() ? t("common.loading") : t("spaces.sync.action")}
            </button>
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
              <p class="spaces__error" role="alert">
                {loadError()}
              </p>
            </Show>
            <Show when={loading()}>
              <p class="spaces__note" role="status">
                {t("common.loading")}
              </p>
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
                <Icon name="monitor" size="md" />
                <span class="spaces__local-copy">
                  <span class="spaces__local-title">{t("desktop.local.title")}</span>
                  <span class="spaces__local-text">
                    {startingLocal() ? t("desktop.starting") : t("desktop.thisComputer.text")}
                  </span>
                </span>
              </button>
            </Show>
            <Show when={rowError()}>
              <p class="spaces__error" role="alert">
                {rowError()}
              </p>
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
                <form class="spaces__add-form" onSubmit={(event) => void add(event)}>
                  <label class="field">
                    <span class="field__label">{t("spaces.add.url")}</span>
                    <input
                      class="input"
                      name="space_url"
                      inputmode="url"
                      autocomplete="url"
                      placeholder={t("spaces.add.placeholder")}
                      value={url()}
                      ref={addInput}
                      onInput={(event) => setUrl(event.currentTarget.value)}
                    />
                    <span class="field__hint">{t("spaces.add.hint")}</span>
                  </label>
                  <div class="spaces__add-actions">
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
                      disabled={connecting() || url().trim() === ""}
                    >
                      {connecting() ? t("spaces.add.connecting") : t("spaces.add.connect")}
                    </button>
                  </div>
                  <Show when={addError()}>
                    <p class="form__error" role="alert">
                      {addError()}
                    </p>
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
