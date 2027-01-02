import { Portal } from "@solidjs/web";
import {
  createEffect,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import {
  openSpaceFileInDesktop,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import {
  createNarrowViewport,
  firstFocusable,
  holdFocusIn,
  openShortcutLayer,
  useModalLayer,
  useReducedMotion,
} from "@/shared/lib/interaction";
import { createHistoryDialog } from "@/shared/lib/navigation";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Spinner from "@/shared/ui/Spinner";
import { fileDownloadUrl, fileInlineUrl, fileThumbUrl } from "../../model/fileMedia";
import { canCopyImage, copyImageToClipboard } from "./copyImage";
import { useLightboxGesture } from "./useLightboxGesture";
import "./FileLightbox.css";

export interface FileLightboxImage {
  id: string;
  name: string;
  /** Overrides the File store's inline route, for an authorized Run picture or a draft blob. */
  src?: string;
  /** Instant cached thumbnail shown under the full image while it loads. */
  previewSrc?: string;
  caption?: string;
}

interface FileLightboxProps {
  // The original single-File API stays valid: a Run action keeps its picture
  // at the authorized Run route, and a File store card names its id and name.
  id?: string | null;
  src?: string;
  previewSrc?: string;
  name?: string;
  // A Message's images open as one set so the reader can step between them.
  images?: FileLightboxImage[];
  index?: number;
  // A caller whose trigger can leave the DOM (for example an image that fails
  // while its viewer is open) names the visible control focus returns to.
  restoreFocus?: HTMLElement | null | ((index?: number) => HTMLElement | undefined);
  onClose: () => void;
  /** Draft previews belong to the composer: only Remove is offered. */
  mode?: "view" | "draft";
  /** Removes the current draft image; the parent updates images and index. */
  onRemove?: (index: number) => void;
  /** Reports the current slide so a caller can restore focus to its own tile. */
  onIndexChange?: (index: number) => void;
  /** Names the history marker; defaults to the lightbox's own dialog step. */
  historyKey?: string;
  /** False when a caller (the app's File overlay) already owns the history step. */
  ownHistory?: boolean;
}

function desktopFiles(): boolean {
  const bridge = spacePageBridge();
  return (
    typeof bridge?.openSpaceFile === "function" && typeof bridge?.saveSpaceFileAs === "function"
  );
}

function clamp(index: number, length: number): number {
  if (length <= 0) return 0;
  return Math.min(Math.max(index, 0), length - 1);
}

export default function FileLightbox(props: FileLightboxProps) {
  const narrow = createNarrowViewport();
  const desktop = () => !narrow();
  const reduced = useReducedMotion();
  const titleId = createUniqueId();
  useModalLayer(() => true);

  let rootLayer: HTMLDivElement | undefined;
  let stage: HTMLDivElement | undefined;
  let plane: HTMLDivElement | undefined;
  let header: HTMLElement | undefined;
  let footer: HTMLElement | undefined;
  let film: HTMLDivElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let fullImage: HTMLImageElement | undefined;
  let previewImage: HTMLImageElement | undefined;
  let navPrev: HTMLButtonElement | undefined;
  let navNext: HTMLButtonElement | undefined;

  const opener =
    typeof document !== "undefined" && document.activeElement instanceof HTMLElement
      ? document.activeElement
      : null;

  const items = (): FileLightboxImage[] => {
    if (props.images !== undefined) return props.images;
    return [
      {
        id: props.id ?? "",
        name: props.name ?? "",
        src: props.src,
        previewSrc: props.previewSrc,
      },
    ];
  };

  const [current, setCurrent] = createSignal(
    untrack(() => clamp(props.index ?? 0, items().length)),
  );
  const [retrySeed, setRetrySeed] = createSignal(0);
  const [fullLoaded, setFullLoaded] = createSignal(false);
  const [fullFailed, setFullFailed] = createSignal(false);
  const [previewFailed, setPreviewFailed] = createSignal(false);
  const [fullDimensions, setFullDimensions] = createSignal<{
    width: number;
    height: number;
  } | null>(null);
  const [showSpinner, setShowSpinner] = createSignal(false);
  const [notice, setNotice] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [copied, setCopied] = createSignal(false);
  const [copying, setCopying] = createSignal(false);
  const [chromeHidden, setChromeHidden] = createSignal(false);
  const [planeAbove, setPlaneAbove] = createSignal<number | null>(null);
  const [planeBelow, setPlaneBelow] = createSignal<number | null>(null);
  const [stageWidth, setStageWidth] = createSignal(0);
  const [announcement, setAnnouncement] = createSignal("");

  const currentItem = () => items()[current()];
  const multiple = () => items().length > 1;
  const itemName = () => currentItem()?.name ?? props.name ?? "";

  const previewSrcFor = (item: FileLightboxImage): string | undefined => {
    if (item.previewSrc) return item.previewSrc;
    if (item.src !== undefined || item.id === "") return undefined;
    return fileThumbUrl(item.id, "md");
  };
  const imageSrc = (item: FileLightboxImage): string =>
    item.src ?? (item.id === "" ? "" : fileInlineUrl(item.id));
  const currentSrc = () => {
    const item = currentItem();
    return item ? imageSrc(item) : "";
  };
  const hasPreview = () => {
    const item = currentItem();
    return item !== undefined && previewSrcFor(item) !== undefined;
  };
  const activePreviewSrc = () => {
    const item = currentItem();
    if (!item || fullLoaded() || previewFailed()) return undefined;
    return previewSrcFor(item);
  };
  const broken = () => fullFailed() && (!hasPreview() || previewFailed());
  const fullLoadFailedWithPreview = () => fullFailed() && hasPreview() && !previewFailed();

  const actionId = () => {
    if (props.mode === "draft") return null;
    const item = currentItem();
    if (!item) return null;
    if (props.images === undefined && (props.id === null || props.id === undefined)) return null;
    return item.id === "" ? null : item.id;
  };

  const resolution = () => {
    const size = fullDimensions();
    return size ? `${size.width} × ${size.height}` : null;
  };

  const slideKey = () => {
    const item = currentItem();
    if (!item) return `empty\0${current()}`;
    return `${current()}\0${item.id}\0${item.src ?? ""}\0${item.previewSrc ?? ""}`;
  };
  const imageKey = () => `${slideKey()}\0${retrySeed()}`;

  let actionGeneration = 0;
  let loadGeneration = 0;
  let positionedKey: string | null = null;
  let spinnerTimer: ReturnType<typeof setTimeout> | undefined;
  let copiedTimer: ReturnType<typeof setTimeout> | undefined;
  let announceTimer: ReturnType<typeof setTimeout> | undefined;
  let closing = false;

  const ownHistory = () => props.ownHistory !== false;
  const historyDialog = createHistoryDialog({
    isMobile: () => narrow(),
    key: props.historyKey ?? "FileLightbox",
    onClose: () => props.onClose(),
  });
  createEffect(
    () => ownHistory(),
    (own) => {
      untrack(() => {
        if (own) historyDialog.show();
      });
    },
  );

  function requestClose(): void {
    if (closing) return;
    closing = true;
    if (ownHistory()) historyDialog.close();
    else props.onClose();
  }

  function clearSpinnerTimer(): void {
    if (spinnerTimer !== undefined) {
      clearTimeout(spinnerTimer);
      spinnerTimer = undefined;
    }
  }

  function clearCopiedTimer(): void {
    if (copiedTimer !== undefined) {
      clearTimeout(copiedTimer);
      copiedTimer = undefined;
    }
  }

  function armSpinner(): void {
    clearSpinnerTimer();
    if (!hasPreview()) return;
    const generation = loadGeneration;
    spinnerTimer = setTimeout(() => {
      spinnerTimer = undefined;
      if (generation === loadGeneration && !fullLoaded() && !fullFailed()) {
        setShowSpinner(true);
      }
    }, 400);
  }

  // The gesture engine owns zoom, pan, pinch, swipe, pull, wheel, and keys.
  const { gesture, state } = useLightboxGesture({
    desktop: untrack(desktop),
    isMobile: () => narrow(),
    reducedMotion: () => reduced(),
    isChromeHidden: () => chromeHidden(),
    imageCount: untrack(() => items().length),
    index: untrack(current),
    onClose: requestClose,
    onStep: (delta) => moveBy(delta),
    onToggleChrome: () => setChromeHidden((value) => !value),
  });

  createEffect(
    () => ({ count: items().length, index: current() }),
    ({ count, index }) => {
      gesture.setImageCount(count);
      gesture.setIndex(index);
    },
  );

  createEffect(
    () => !broken() && currentItem() !== undefined,
    (interactive) => gesture.setInteractive(interactive),
  );

  createEffect(
    () => state().zoomed,
    (zoomed) => {
      untrack(() => {
        if (!zoomed && chromeHidden()) setChromeHidden(false);
      });
    },
  );

  // Keep the current slide in sync with the caller's index and list length.
  createEffect(
    () => [props.index, items().length] as const,
    ([index, length]) => {
      untrack(() => {
        if (index !== undefined) setCurrent(clamp(index, length));
        else setCurrent((value) => clamp(value, length));
      });
    },
  );

  function moveBy(delta: number): void {
    if (!multiple()) return;
    const next = current() + delta;
    if (next < 0 || next >= items().length) return;
    setCurrent(next);
    props.onIndexChange?.(next);
  }

  function goTo(index: number, focus?: "thumb" | "nav"): void {
    const next = clamp(index, items().length);
    if (next === current()) {
      if (focus === "thumb") {
        queueMicrotask(() => {
          film?.querySelector<HTMLElement>(`[data-thumb-index="${next}"]`)?.focus({
            preventScroll: true,
          });
        });
      }
      return;
    }
    setCurrent(next);
    props.onIndexChange?.(next);
    if (focus === "thumb") {
      queueMicrotask(() => {
        film?.querySelector<HTMLElement>(`[data-thumb-index="${next}"]`)?.focus({
          preventScroll: true,
        });
      });
    }
  }

  function navigate(delta: -1 | 1): void {
    const next = current() + delta;
    if (next < 0 || next >= items().length) return;
    moveBy(delta);
    queueMicrotask(() => {
      if (delta < 0 && navPrev?.disabled) navNext?.focus({ preventScroll: true });
      else if (delta > 0 && navNext?.disabled) navPrev?.focus({ preventScroll: true });
    });
  }

  // New slide: reset loading, notices, and the gesture's image transform.
  createEffect(slideKey, () => {
    loadGeneration += 1;
    const generation = loadGeneration;
    untrack(() => {
      actionGeneration += 1;
      setNotice(null);
      setBusy(false);
      setCopying(false);
      setCopied(false);
      clearCopiedTimer();
      setFullLoaded(false);
      setFullFailed(false);
      setPreviewFailed(false);
      setShowSpinner(false);
      setFullDimensions(null);
      setRetrySeed(0);
      positionedKey = null;
      clearSpinnerTimer();
      gesture.clearImage();
      if (hasPreview()) armSpinner();
    });
    return () => {
      if (generation === loadGeneration) clearSpinnerTimer();
    };
  });

  // A draft whose last picture was removed closes itself and returns focus.
  createEffect(
    () => props.mode === "draft" && items().length === 0,
    (empty) => {
      if (empty) untrack(requestClose);
    },
  );

  async function onFullLoad(): Promise<void> {
    const image = fullImage;
    if (!image?.isConnected) return;
    const generation = loadGeneration;
    if (typeof image.decode === "function") {
      await image.decode().catch(() => {});
    }
    if (generation !== loadGeneration || !image.isConnected) return;
    const width = image.naturalWidth;
    const height = image.naturalHeight;
    if (width > 0 && height > 0) {
      const key = slideKey();
      const reset = positionedKey !== key;
      positionedKey = key;
      gesture.setImage(width, height, { reset, preview: false });
      setFullDimensions({ width, height });
    }
    setFullLoaded(true);
    setShowSpinner(false);
    clearSpinnerTimer();
  }

  function onPreviewLoad(): void {
    const image = previewImage;
    if (!image?.isConnected || fullLoaded()) return;
    const width = image.naturalWidth;
    const height = image.naturalHeight;
    if (width <= 0 || height <= 0) return;
    const key = slideKey();
    const reset = positionedKey !== key;
    positionedKey = key;
    gesture.setImage(width, height, { reset, preview: true });
  }

  function onFullError(): void {
    clearSpinnerTimer();
    setShowSpinner(false);
    setFullLoaded(false);
    setFullFailed(true);
  }

  function onPreviewError(): void {
    setPreviewFailed(true);
  }

  function retry(): void {
    loadGeneration += 1;
    clearSpinnerTimer();
    setFullFailed(false);
    setFullLoaded(false);
    setPreviewFailed(false);
    setShowSpinner(false);
    setFullDimensions(null);
    setRetrySeed((value) => value + 1);
    if (hasPreview()) armSpinner();
  }

  // If the browser already has the full image in memory (a revisited slide or
  // a reopened lightbox), reveal it at once instead of waiting for an event.
  createEffect(imageKey, () => {
    untrack(() => {
      const image = fullImage;
      if (image?.isConnected && image.complete && image.naturalWidth > 0) {
        void onFullLoad();
        return;
      }
      const preview = previewImage;
      if (
        preview?.isConnected &&
        preview.complete &&
        preview.naturalWidth > 0 &&
        !fullLoaded() &&
        !previewFailed()
      ) {
        onPreviewLoad();
      }
    });
  });

  // Announce zoom changes after a short quiet window.
  createEffect(
    () => state().percent,
    (percent) => {
      if (announceTimer !== undefined) clearTimeout(announceTimer);
      announceTimer = setTimeout(() => {
        announceTimer = undefined;
        setAnnouncement(t("chat.file.zoomLevel", { percent }));
      }, 160);
    },
  );

  // Stage geometry and the fixed chrome heights define the available plane.
  function measureStage(): void {
    if (!plane) return;
    const width = plane.clientWidth;
    const height = plane.clientHeight;
    untrack(() => {
      setStageWidth(width);
      gesture.setStage(width, height, desktop());
    });
  }

  function measureChrome(): void {
    untrack(() => {
      if (header) {
        const height = header.offsetHeight;
        if (height > 0) setPlaneAbove(height);
      }
      if (footer) {
        let height = footer.offsetHeight;
        if (height > 0) {
          // The filmstrip is hidden while zoomed, but the plane keeps the
          // geometry it had at 1x so zooming never shifts the image's fit.
          if (multiple() && state().zoomed) {
            height += desktop() ? 54 + 12 : 50 + 8;
          }
          setPlaneBelow(height);
        }
      }
    });
  }

  createEffect(
    () => null,
    () => {
      untrack(() => {
        measureStage();
        measureChrome();
      });
      const onResize = () => {
        measureStage();
        measureChrome();
      };
      const onWheel = (event: WheelEvent) => {
        if (!plane) return;
        const rect = plane.getBoundingClientRect();
        const handled = gesture.wheel({
          deltaX: event.deltaX,
          deltaY: event.deltaY,
          deltaMode: event.deltaMode,
          ctrlKey: event.ctrlKey,
          metaKey: event.metaKey,
          x: event.clientX - rect.left - rect.width / 2,
          y: event.clientY - rect.top - rect.height / 2,
          time: event.timeStamp,
        });
        if (handled && event.cancelable) event.preventDefault();
      };
      const onInterrupt = () => {
        gesture.interrupt();
      };
      const onVisibilityChange = () => {
        if (document.visibilityState === "hidden") gesture.interrupt();
      };
      window.addEventListener("resize", onResize);
      window.addEventListener("blur", onInterrupt);
      document.addEventListener("visibilitychange", onVisibilityChange);
      plane?.addEventListener("wheel", onWheel, { passive: false });
      let observer: ResizeObserver | undefined;
      if (typeof ResizeObserver === "function") {
        observer = new ResizeObserver(onResize);
        if (plane) observer.observe(plane);
        if (header) observer.observe(header);
        if (footer) observer.observe(footer);
      }
      return () => {
        window.removeEventListener("resize", onResize);
        window.removeEventListener("blur", onInterrupt);
        document.removeEventListener("visibilitychange", onVisibilityChange);
        plane?.removeEventListener("wheel", onWheel);
        observer?.disconnect();
      };
    },
  );

  createEffect(
    () =>
      [
        narrow(),
        current(),
        items().length,
        currentItem()?.caption,
        broken(),
        fullLoadFailedWithPreview(),
      ] as const,
    () => {
      queueMicrotask(() => {
        untrack(() => {
          measureChrome();
        });
      });
    },
  );

  // Scroll the selected thumbnail into the middle of the strip.
  createEffect(
    () => [current(), items().length] as const,
    ([index, count]) => {
      if (count <= 1) return;
      queueMicrotask(() => {
        const strip = film;
        if (!strip) return;
        const selected = strip.querySelector<HTMLElement>(`[data-thumb-index="${index}"]`);
        if (!selected) return;
        strip.scrollLeft = selected.offsetLeft + selected.offsetWidth / 2 - strip.clientWidth / 2;
      });
    },
  );

  // Keyboard: viewport keys, plus Tab revealing hidden chrome.
  createEffect(
    () => null,
    () => {
      const onKeyDown = (event: KeyboardEvent) => {
        if (event.defaultPrevented || event.isComposing) return;
        if (event.key === "Tab") {
          untrack(() => {
            if (chromeHidden()) setChromeHidden(false);
          });
          return;
        }
        if (event.key === "Escape") return;
        const handled = gesture.keyDown(event.key, {
          ctrlKey: event.ctrlKey,
          metaKey: event.metaKey,
          altKey: event.altKey,
        });
        if (handled) event.preventDefault();
      };
      document.addEventListener("keydown", onKeyDown);
      return () => document.removeEventListener("keydown", onKeyDown);
    },
  );

  // Escape closes the topmost layer; Tab stays inside the viewer.
  createEffect(
    () => null,
    () => {
      const releaseTrap = holdFocusIn({
        panel: () => stage,
        fallback: () => closeButton ?? firstFocusable(stage),
      });
      const releaseLayer = openShortcutLayer({ id: "dialog", close: requestClose });
      return () => {
        releaseTrap();
        releaseLayer();
      };
    },
  );

  let covered: HTMLElement[] = [];
  function releaseCovered(): void {
    for (const element of covered) element.inert = false;
    covered = [];
  }
  function syncInert(): void {
    releaseCovered();
    const host = rootLayer?.parentElement;
    if (!rootLayer || !host) return;
    for (const child of Array.from(host.children)) {
      if (child === rootLayer) break;
      if (!(child instanceof HTMLElement) || child.inert) continue;
      child.inert = true;
      covered.push(child);
    }
  }

  function resolveRestoreTarget(index: number): HTMLElement | undefined {
    const explicit =
      typeof props.restoreFocus === "function" ? props.restoreFocus(index) : props.restoreFocus;
    const target = explicit ?? opener;
    return target?.isConnected ? target : undefined;
  }

  onSettled(() => {
    syncInert();
    const focusInitial = () => {
      if (stage?.isConnected && !stage.contains(document.activeElement)) {
        (closeButton ?? firstFocusable(stage) ?? stage)?.focus({ preventScroll: true });
      }
    };
    focusInitial();
    queueMicrotask(focusInitial);
    return () => {
      releaseCovered();
      untrack(() => {
        const target = resolveRestoreTarget(current());
        if (target?.isConnected) target.focus({ preventScroll: true });
      });
    };
  });

  onCleanup(() => {
    actionGeneration += 1;
    loadGeneration += 1;
    clearSpinnerTimer();
    clearCopiedTimer();
    if (announceTimer !== undefined) clearTimeout(announceTimer);
  });

  // Shell actions keep the File card's contract: a refused open or save says
  // what went wrong, and a dismissed save dialog leaves the viewer as it was.
  async function openFile(id: string): Promise<void> {
    if (!desktopFiles() || busy()) return;
    const generation = ++actionGeneration;
    setBusy(true);
    setNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(id, itemName());
      if (generation !== actionGeneration) return;
      if (answer.ok === false) {
        setNotice(
          answer.error ? t("file.openFailed", { error: answer.error }) : t("file.unavailable"),
        );
      } else if (answer.revealed) {
        setNotice(t("file.revealed"));
      }
    } finally {
      if (generation === actionGeneration) setBusy(false);
    }
  }

  async function saveFileAs(id: string): Promise<void> {
    if (!desktopFiles() || busy()) return;
    const generation = ++actionGeneration;
    setBusy(true);
    setNotice(null);
    try {
      const answer = await saveSpaceFileAsInDesktop(id, itemName());
      if (generation !== actionGeneration) return;
      if (answer.ok === false && !answer.canceled) {
        setNotice(
          answer.error ? t("file.saveFailed", { error: answer.error }) : t("file.unavailable"),
        );
      }
    } finally {
      if (generation === actionGeneration) setBusy(false);
    }
  }

  const copySupported = canCopyImage();
  const showCopy = () =>
    desktop() &&
    copySupported &&
    props.mode !== "draft" &&
    !broken() &&
    currentItem() !== undefined;

  async function copyCurrent(): Promise<void> {
    const item = currentItem();
    if (!item || copying() || broken()) return;
    const key = imageKey();
    setCopying(true);
    const ok = await copyImageToClipboard({
      src: imageSrc(item),
      element: fullLoaded() ? fullImage : null,
    });
    if (key !== imageKey()) {
      setCopying(false);
      return;
    }
    setCopying(false);
    if (ok) {
      setNotice(null);
      setCopied(true);
      clearCopiedTimer();
      copiedTimer = setTimeout(() => {
        copiedTimer = undefined;
        if (key === imageKey()) setCopied(false);
      }, 2000);
    } else {
      setCopied(false);
      setNotice(t("chat.file.copyImageFailed"));
    }
  }

  function removeDraft(): void {
    if (props.mode !== "draft") return;
    props.onRemove?.(current());
  }

  const ghostItem = (): FileLightboxImage | null => {
    const direction = state().swipeDirection;
    if (!direction || state().swipe === 0) return null;
    return items()[current() + direction] ?? null;
  };

  const mediaStyle = () => ({
    width: `${state().baseWidth}px`,
    height: `${state().baseHeight}px`,
    transform: `translate3d(${state().x + state().swipe}px, ${state().y + state().pull}px, 0) scale(${state().imageScale})`,
  });

  const ghostStyle = () => ({
    transform: `translateX(${state().swipe + state().swipeDirection * stageWidth()}px)`,
  });

  const planeStyle = () => {
    const style: Record<string, string> = {};
    if (planeAbove() !== null) style.top = `${planeAbove()}px`;
    if (planeBelow() !== null) style.bottom = `${planeBelow()}px`;
    return style;
  };

  const resetLabel = () => {
    if (state().read) return t("chat.file.zoomReset");
    return `${state().zoom.toFixed(1)}× · ${t("chat.file.zoomResetShort")}`;
  };

  return (
    <Portal>
      <div
        ref={rootLayer}
        class={[
          "file-lightbox",
          props.mode === "draft" ? "file-lightbox--draft" : "",
          chromeHidden() ? "file-lightbox--pure" : "",
          state().zoomed ? "file-lightbox--zoomed" : "",
          state().dragging ? "file-lightbox--grabbing" : "",
          state().pulling ? "file-lightbox--pulling" : "",
          state().easing ? "file-lightbox--easing" : "",
          broken() ? "file-lightbox--broken" : "",
        ]
          .filter(Boolean)
          .join(" ")}
      >
        <div
          class="file-lightbox__backdrop"
          style={{ "--file-lightbox-shade": `${state().backgroundShade}` }}
        />
        <div
          ref={stage}
          class="file-lightbox__stage"
          role="dialog"
          aria-modal="true"
          aria-labelledby={titleId}
          tabindex={-1}
          data-focus-owner={titleId}
          onFocusIn={() => {
            if (chromeHidden()) setChromeHidden(false);
          }}
        >
          <header ref={header} class="file-lightbox__head">
            <div class="file-lightbox__identity">
              <h2 class="file-lightbox__name" id={titleId} dir="auto">
                {itemName()}
              </h2>
              <Show when={showSpinner()}>
                <Spinner size="sm" class="file-lightbox__spinner" />
              </Show>
              <Show when={!narrow() && !broken() && resolution()}>
                {(text) => <span class="file-lightbox__resolution">{text()}</span>}
              </Show>
            </div>
            <Show when={multiple()}>
              <span class="file-lightbox__counter" aria-live="polite">
                {t("chat.file.counter", {
                  index: current() + 1,
                  count: items().length,
                })}
              </span>
            </Show>
            <IconButton
              ref={(element) => {
                closeButton = element;
              }}
              class="dialog__close file-lightbox__close"
              icon="x"
              label={t("chat.file.close")}
              onClick={requestClose}
            />
          </header>

          <Show when={multiple() && desktop()}>
            <button
              ref={navPrev}
              type="button"
              class="file-lightbox__nav file-lightbox__nav--prev"
              aria-label={t("chat.file.previous")}
              disabled={current() <= 0}
              onClick={() => navigate(-1)}
            >
              <Icon name="chevron-left" size="md" />
            </button>
            <button
              ref={navNext}
              type="button"
              class="file-lightbox__nav file-lightbox__nav--next"
              aria-label={t("chat.file.next")}
              disabled={current() >= items().length - 1}
              onClick={() => navigate(1)}
            >
              <Icon name="chevron-right" size="md" />
            </button>
          </Show>

          {/* biome-ignore lint/a11y/noStaticElementInteractions: the plane owns the pointer and wheel gesture surface; keyboard access lives on the dialog. */}
          <div
            ref={plane}
            class="file-lightbox__plane"
            style={planeStyle()}
            onPointerDown={(event) => {
              if (event.button !== undefined && event.button !== 0) return;
              if ((event.target as Element | null)?.closest("button, a")) return;
              if (typeof plane?.setPointerCapture === "function") {
                try {
                  plane.setPointerCapture(event.pointerId);
                } catch {
                  // Pointer capture is best-effort in environments without it.
                }
              }
              const rect = plane?.getBoundingClientRect() ?? {
                left: 0,
                top: 0,
                width: 0,
                height: 0,
              };
              const onImage = Boolean(
                (event.target as Element | null)?.closest(".file-lightbox__media"),
              );
              gesture.pointerDown({
                id: event.pointerId ?? 1,
                x: event.clientX - rect.left - rect.width / 2,
                y: event.clientY - rect.top - rect.height / 2,
                time: event.timeStamp,
                pointerType: event.pointerType,
                button: event.button,
                onImage,
              });
            }}
            onPointerMove={(event) => {
              const rect = plane?.getBoundingClientRect() ?? {
                left: 0,
                top: 0,
                width: 0,
                height: 0,
              };
              gesture.pointerMove({
                id: event.pointerId ?? 1,
                x: event.clientX - rect.left - rect.width / 2,
                y: event.clientY - rect.top - rect.height / 2,
                time: event.timeStamp,
              });
            }}
            onPointerUp={(event) => {
              const rect = plane?.getBoundingClientRect() ?? {
                left: 0,
                top: 0,
                width: 0,
                height: 0,
              };
              gesture.pointerUp({
                id: event.pointerId ?? 1,
                x: event.clientX - rect.left - rect.width / 2,
                y: event.clientY - rect.top - rect.height / 2,
                time: event.timeStamp,
              });
              if (
                typeof plane?.hasPointerCapture === "function" &&
                typeof plane.releasePointerCapture === "function" &&
                plane.hasPointerCapture(event.pointerId)
              ) {
                try {
                  plane.releasePointerCapture(event.pointerId);
                } catch {
                  // Capture may already be released by the browser.
                }
              }
            }}
            onPointerCancel={(event) => {
              gesture.pointerCancel(event.pointerId ?? 1);
            }}
            onLostPointerCapture={(event) => {
              if (gesture.isTracking(event.pointerId ?? 1)) gesture.interrupt();
            }}
            onContextMenu={(event) => {
              if (
                narrow() ||
                (event as MouseEvent & { pointerType?: string }).pointerType === "touch"
              ) {
                event.preventDefault();
              }
            }}
          >
            <Show when={!broken()}>
              <div
                class={`file-lightbox__media${state().easing ? " file-lightbox__media--easing" : ""}`}
                style={mediaStyle()}
              >
                <Show keyed when={currentItem() ? imageKey() : null}>
                  {(key) => (
                    <>
                      <img
                        ref={(element) => {
                          fullImage = element;
                        }}
                        class="file-lightbox__image"
                        src={currentSrc()}
                        alt={itemName()}
                        decoding="async"
                        draggable="false"
                        data-loading={
                          hasPreview() && !previewFailed() && !fullLoaded() ? "true" : undefined
                        }
                        onLoad={() => {
                          if (key === imageKey()) void onFullLoad();
                        }}
                        onError={() => {
                          if (key === imageKey()) onFullError();
                        }}
                      />
                      <Show when={activePreviewSrc()}>
                        {(src) => (
                          <img
                            ref={(element) => {
                              previewImage = element;
                            }}
                            class="file-lightbox__preview"
                            src={src()}
                            alt=""
                            aria-hidden="true"
                            decoding="async"
                            draggable="false"
                            onLoad={() => {
                              if (key === imageKey()) onPreviewLoad();
                            }}
                            onError={() => {
                              if (key === imageKey()) onPreviewError();
                            }}
                          />
                        )}
                      </Show>
                    </>
                  )}
                </Show>
              </div>
              <Show when={ghostItem()}>
                {(item) => (
                  <div class="file-lightbox__ghost" style={ghostStyle()} aria-hidden="true">
                    <img src={previewSrcFor(item()) ?? imageSrc(item())} alt="" draggable="false" />
                  </div>
                )}
              </Show>
            </Show>
            <Show when={broken()}>
              <div class="file-lightbox__broken" role="status">
                <Icon name="image" size="lg" />
                <p>{t("chat.file.loadFailed")}</p>
                <button type="button" class="file-lightbox__retry" onClick={retry}>
                  {t("chat.file.retry")}
                </button>
              </div>
            </Show>
          </div>

          <footer ref={footer} class="file-lightbox__foot">
            <Show when={fullLoadFailedWithPreview()}>
              <p class="file-lightbox__note" role="status">
                <span>{t("chat.file.fullLoadFailed")}</span>
                <button type="button" class="file-lightbox__retry" onClick={retry}>
                  {t("chat.file.retry")}
                </button>
              </p>
            </Show>
            <Show when={notice()}>
              {(text) => (
                <p class="file-lightbox__note" role="status">
                  {text()}
                </p>
              )}
            </Show>
            <Show when={currentItem()?.caption}>
              {(caption) => <p class="file-lightbox__caption">{caption()}</p>}
            </Show>
            <Show when={multiple()}>
              {/* biome-ignore lint/a11y/useSemanticElements: the strip groups thumbnail buttons, not form fields. */}
              <div
                ref={film}
                class="file-lightbox__film"
                role="group"
                aria-label={t("chat.file.thumbnailList")}
              >
                <For each={items()}>
                  {(item, index) => (
                    <button
                      type="button"
                      class="file-lightbox__thumb"
                      data-thumb-index={index()}
                      aria-label={t("chat.file.viewIndexed", {
                        index: index() + 1,
                        count: items().length,
                        name: item.name,
                      })}
                      aria-pressed={index() === current() ? "true" : "false"}
                      onClick={() => goTo(index(), "thumb")}
                    >
                      <img
                        src={previewSrcFor(item) ?? imageSrc(item)}
                        alt=""
                        loading="lazy"
                        decoding="async"
                        draggable="false"
                      />
                    </button>
                  )}
                </For>
              </div>
            </Show>
            <div class="file-lightbox__actions-row">
              <Show when={desktop() && !broken()}>
                <div class="file-lightbox__zoom">
                  <button
                    type="button"
                    class="file-lightbox__zoom-btn"
                    aria-label={t("chat.file.zoomOut")}
                    disabled={state().zoom <= 1.001}
                    onClick={() => gesture.zoomOut()}
                  >
                    <Icon name="minus" size="sm" />
                  </button>
                  <button
                    type="button"
                    class="file-lightbox__zoom-level"
                    aria-label={
                      state().zoom > 1.001 ? t("chat.file.zoomReset") : t("chat.file.zoomActual")
                    }
                    onClick={() => gesture.toggleFitActual()}
                  >
                    {state().read ? t("chat.file.zoomFitShort") : `${state().percent}%`}
                  </button>
                  <button
                    type="button"
                    class="file-lightbox__zoom-btn"
                    aria-label={t("chat.file.zoomIn")}
                    disabled={state().zoom >= state().maxZoom - 0.001}
                    onClick={() => gesture.zoomIn()}
                  >
                    <Icon name="plus" size="sm" />
                  </button>
                </div>
              </Show>
              <Show when={narrow() && !broken() && state().zoomed}>
                <button
                  type="button"
                  class="file-lightbox__reset"
                  aria-label={t("chat.file.zoomReset")}
                  onClick={() => gesture.resetView(true)}
                >
                  {resetLabel()}
                </button>
              </Show>
              <div class="file-lightbox__actions">
                <Show
                  when={props.mode === "draft"}
                  fallback={
                    <>
                      <Show when={showCopy()}>
                        <button
                          type="button"
                          class="file-lightbox__action"
                          disabled={busy() || copying()}
                          aria-label={
                            copied() ? t("chat.file.copiedImage") : t("chat.file.copyImage")
                          }
                          onClick={() => void copyCurrent()}
                        >
                          <Icon name={copied() ? "check" : "copy"} size="sm" />
                          <span>
                            {copied() ? t("chat.file.copiedImage") : t("chat.file.copyImage")}
                          </span>
                        </button>
                      </Show>
                      <Show when={actionId()}>
                        {(id) => (
                          <Show
                            when={desktopFiles()}
                            fallback={
                              <a
                                class="file-lightbox__action file-lightbox__download"
                                href={fileDownloadUrl(id())}
                                download={itemName()}
                                aria-label={t("chat.file.download", { name: itemName() })}
                              >
                                <Icon name="download" size="sm" />
                                <span>{t("chat.file.downloadShort")}</span>
                              </a>
                            }
                          >
                            <button
                              type="button"
                              class="file-lightbox__action"
                              aria-label={t("file.openNamed", { name: itemName() })}
                              disabled={busy()}
                              onClick={() => void openFile(id())}
                            >
                              <Icon name="external" size="sm" />
                              <span>{t("file.open")}</span>
                            </button>
                            <button
                              type="button"
                              class="file-lightbox__action"
                              aria-label={t("file.saveAsNamed", { name: itemName() })}
                              disabled={busy()}
                              onClick={() => void saveFileAs(id())}
                            >
                              <Icon name="download" size="sm" />
                              <span>{t("file.saveAs")}</span>
                            </button>
                          </Show>
                        )}
                      </Show>
                    </>
                  }
                >
                  <button
                    type="button"
                    class="file-lightbox__action file-lightbox__action--draft"
                    onClick={removeDraft}
                  >
                    <Icon name="trash" size="sm" />
                    <span>{t("chat.attachments.removeDraft")}</span>
                  </button>
                </Show>
              </div>
            </div>
          </footer>
          <div class="sr-only" aria-live="polite" aria-atomic="true">
            {announcement()}
          </div>
        </div>
      </div>
    </Portal>
  );
}
