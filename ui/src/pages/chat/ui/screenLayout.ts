// The Screen panel's surface layout: the landscape chrome (bars versus
// floating pills), the takeover notice timer, and the focus targets a room,
// expanded card, or edge handle returns to. The panel supplies its refs and
// the surrounding overlay state this layout reacts to.
import { createSignal, untrack } from "solid-js";
import { initialLandscape, LANDSCAPE_QUERY, TAKEOVER_NOTICE_MS } from "./screenSupport";

export interface ScreenLayoutInputs {
  props: { immersive?: boolean };
  error: () => string | null;
  vaultOpen: () => boolean;
  keysOpen: () => boolean;
  workbenchOpen: () => boolean;
  expanded: () => boolean;
  closeVaultPicker: () => void;
  closeDesktopKeys: () => void;
  root: () => HTMLElement | undefined;
  backButton: () => HTMLButtonElement | undefined;
  closeButton: () => HTMLButtonElement | undefined;
  host: () => HTMLDivElement | undefined;
}

export function createScreenLayout(inputs: ScreenLayoutInputs) {
  const {
    props,
    error,
    vaultOpen,
    keysOpen,
    workbenchOpen,
    expanded,
    closeVaultPicker,
    closeDesktopKeys,
    root,
    backButton,
    closeButton,
    host,
  } = inputs;
  // A short landscape phone gives the picture the viewport: the head and foot
  // float as pills and can collapse to an edge handle.
  const [landscape, setLandscape] = createSignal(initialLandscape());
  const [chromeCollapsed, setChromeCollapsed] = createSignal(false);
  // The takeover notice fades after a moment rather than occupying space.
  const [takeoverNotice, setTakeoverNotice] = createSignal(false);
  let noticeTimer: ReturnType<typeof setTimeout> | null = null;
  let landscapeQuery: MediaQueryList | null = null;
  let syncLandscape: (() => void) | null = null;
  // The first sync adopts the opening orientation, so a room that opens
  // directly in landscape starts collapsed to the picture like a rotation.
  let landscapeInitialized = false;

  // The takeover notice replaces the old permanent hint: it says who has the
  // screen and how to leave, then fades out of the picture's way.
  function showTakeoverNotice() {
    stopTakeoverNotice();
    setTakeoverNotice(true);
    if (typeof setTimeout !== "function") return;
    noticeTimer = setTimeout(() => {
      noticeTimer = null;
      setTakeoverNotice(false);
    }, TAKEOVER_NOTICE_MS);
  }

  function stopTakeoverNotice() {
    if (noticeTimer !== null) clearTimeout(noticeTimer);
    noticeTimer = null;
    setTakeoverNotice(false);
  }

  function collapseChrome() {
    closeVaultPicker();
    closeDesktopKeys();
    setChromeCollapsed(true);
    if (typeof queueMicrotask === "function") {
      queueMicrotask(() =>
        root()?.querySelector<HTMLElement>(".screen__handle")?.focus({ preventScroll: true }),
      );
    }
  }

  function expandChrome() {
    setChromeCollapsed(false);
    if (typeof queueMicrotask === "function") {
      queueMicrotask(() =>
        root()
          ?.querySelector<HTMLElement>(".screen__chrome-toggle")
          ?.focus({ preventScroll: true }),
      );
    }
  }

  // Where a room or expanded card places focus when it opens: the edge handle
  // when landscape chrome starts collapsed (the head is hidden), otherwise the
  // visible back or close control, and finally the picture.
  function focusSurfaceEntry() {
    if (landscape() && chromeCollapsed()) {
      root()?.querySelector<HTMLElement>(".screen__handle")?.focus({ preventScroll: true });
      return;
    }
    const target = props.immersive ? backButton() : closeButton();
    if (target?.isConnected) {
      target.focus({ preventScroll: true });
      return;
    }
    host()?.querySelector<HTMLCanvasElement>("canvas")?.focus({ preventScroll: true });
  }

  // A collapse that just changed the landscape state renders its edge handle
  // on the next reactive pass; wait a task so the handle exists before it
  // takes focus (the same reason `collapseChrome` defers its handle focus).
  function focusLandscapeHandle() {
    const run = () => {
      if (landscape() && chromeCollapsed()) {
        root()?.querySelector<HTMLElement>(".screen__handle")?.focus({ preventScroll: true });
      }
    };
    if (typeof queueMicrotask === "function") queueMicrotask(run);
    else run();
  }

  function resyncLandscape() {
    landscapeInitialized = false;
    syncLandscape?.();
  }

  // The landscape query moves the chrome between bars and floating pills; a
  // resize or rotation updates it without a reload. Returns its teardown.
  function watchLandscape(): () => void {
    if (typeof window.matchMedia !== "function") return () => {};
    const query = window.matchMedia(LANDSCAPE_QUERY);
    landscapeQuery = query;
    syncLandscape = () => {
      const wasLandscape = untrack(landscape);
      setLandscape(query.matches);
      if (!query.matches) {
        setChromeCollapsed(false);
        landscapeInitialized = true;
        return;
      }
      if (!wasLandscape || !landscapeInitialized) {
        const expand = untrack(
          () => error() !== null || vaultOpen() || keysOpen() || workbenchOpen(),
        );
        setChromeCollapsed(!expand);
        // Opening or rotating a full-screen surface into collapsed landscape
        // hides the head. Move focus from a hidden head or the background to
        // the edge handle instead of letting it fall to the page.
        if (!expand) {
          const overlay = untrack(() => props.immersive === true) || untrack(expanded);
          const active = document.activeElement;
          const hidden =
            active === null ||
            active === document.body ||
            (active instanceof Element &&
              active.closest(".screen__head, .screen__chrome") !== null);
          if (overlay && hidden) focusLandscapeHandle();
        }
      }
      landscapeInitialized = true;
    };
    syncLandscape();
    query.addEventListener?.("change", syncLandscape);
    return () => {
      if (landscapeQuery && syncLandscape) {
        landscapeQuery.removeEventListener?.("change", syncLandscape);
      }
      landscapeQuery = null;
      syncLandscape = null;
    };
  }

  return {
    landscape,
    chromeCollapsed,
    setChromeCollapsed,
    takeoverNotice,
    showTakeoverNotice,
    stopTakeoverNotice,
    collapseChrome,
    expandChrome,
    focusSurfaceEntry,
    focusLandscapeHandle,
    resyncLandscape,
    watchLandscape,
  };
}
