import { createEffect, createMemo, createSignal, onCleanup, Show, untrack } from "solid-js";
import type { Card, PromoteWidgetResult, SendOutcome } from "@/shared/api";
import { currentLocale, t } from "@/shared/i18n";
import { createWidgetLinkController, ENTITY_KIND_LABEL_KEYS } from "@/shared/lib/domain";
import { byteSize, escapeControls } from "@/shared/lib/format";
import {
  coverSiblingsOf,
  holdFocusIn,
  openShortcutLayer,
  type ResolvedTheme,
  resolvedTheme,
  useModalLayer,
} from "@/shared/lib/interaction";
import { ClientDownloadTooLarge, downloadClientFile } from "@/shared/lib/navigation";
import Button from "@/shared/ui/Button";
import CardPlaceholder from "@/shared/ui/CardPlaceholder";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { useEntityRefResolver } from "@/shared/ui/Markdown";
import WidgetLinkBar from "@/shared/ui/WidgetLinkBar";
import {
  assembleExportHtml,
  type LoadedWidgetAssets,
  loadStandaloneShim,
  loadWidgetAssets,
  loadWidgetHtml,
  promoteWidgetToPage,
  WIDGET_SANDBOX_URL,
} from "../model/widgetAssets";
import {
  clampWidgetHeight,
  DEFAULT_WIDGET_HEIGHT,
  MAX_PROPOSED_MESSAGE_CHARS,
  MAX_WIDGET_COPY_CHARS,
  MAX_WIDGET_DISPLAY_HEIGHT,
  MAX_WIDGET_DOWNLOAD_BYTES,
  safeWidgetDownloadMeta,
  widgetCardReference,
  widgetExportFilename,
} from "../model/widgetCardReference";
import { claimWidgetSlot, pinWidgetSlot, releaseWidgetSlot } from "../model/widgetPool";
import "./InlineWidgetCard.css";

export interface InlineWidgetCardProps {
  card: Card;
  messageId: string;
  /** Whether the current viewer can save this widget as a Page in its conversation. */
  canPromote?: boolean;
  /** Sends a User-confirmed proposed follow-up message in the current conversation. */
  onSend?: (text: string) => Promise<SendOutcome>;
  /** Places proposed text into the composer when the User clicks Edit. */
  onPrompt?: (text: string) => void;
  /** Opens a newly promoted Page in Neha's Page viewer. */
  onOpenPage?: (pageId: string) => void;
}

interface SandboxPayload {
  type?: unknown;
  height?: unknown;
  text?: unknown;
  filename?: unknown;
  content?: unknown;
  url?: unknown;
  message?: unknown;
}

interface PendingDownload {
  filename: string;
  mime: string;
  bytes: Uint8Array<ArrayBuffer>;
}

export default function InlineWidgetCard(props: InlineWidgetCardProps) {
  const parsed = createMemo(() => widgetCardReference(props.card));
  const entityResolver = useEntityRefResolver();

  const [active, setActive] = createSignal(false);
  const [expanded, setExpanded] = createSignal(false);
  // The expanded widget covers the Chat with a scrim and a modal dialog.
  useModalLayer(expanded);
  const [height, setHeight] = createSignal(DEFAULT_WIDGET_HEIGHT);
  const [html, setHtml] = createSignal<string | null>(null);
  const [assets, setAssets] = createSignal<LoadedWidgetAssets | null>(null);
  const [loading, setLoading] = createSignal(false);
  const [loadError, setLoadError] = createSignal(false);
  const [attempt, setAttempt] = createSignal(0);
  const [navigated, setNavigated] = createSignal(false);
  const [runtimeError, setRuntimeError] = createSignal(false);
  const [reloadSeq, setReloadSeq] = createSignal(0);

  const [proposedText, setProposedText] = createSignal<string | null>(null);
  const [sendingProposal, setSendingProposal] = createSignal(false);
  const [proposalError, setProposalError] = createSignal(false);
  const [pendingDownload, setPendingDownload] = createSignal<PendingDownload | null>(null);

  const [promoting, setPromoting] = createSignal(false);
  const [promoted, setPromoted] = createSignal<PromoteWidgetResult | null>(null);
  const [promoteError, setPromoteError] = createSignal(false);

  const [exportError, setExportError] = createSignal<string | null>(null);
  const [copiedNotice, setCopiedNotice] = createSignal(false);

  let containerRef: HTMLElement | undefined;
  let frameRef: HTMLIFrameElement | undefined;
  let expandButtonRef: HTMLButtonElement | undefined;
  let frameMounted = false;
  let copyTimer: ReturnType<typeof setTimeout> | undefined;
  let latestHtml: string | null = null;
  let latestAssets: LoadedWidgetAssets | null = null;
  let latestTheme: ResolvedTheme = "light";
  let isExpandedSnapshot = false;

  function openExpanded() {
    if (!active()) activate(true);
    setExpanded(true);
    queueMicrotask(() => expandButtonRef?.focus());
  }

  function closeExpanded() {
    setExpanded(false);
    queueMicrotask(() => expandButtonRef?.focus());
  }

  const linkController = createWidgetLinkController({
    resolver: () => entityResolver,
    beforeOpen: () => {
      if (expanded()) setExpanded(false);
    },
  });
  const linkEntityLabel = () => {
    const current = linkController.pending();
    return current?.kind === "entity" ? t(ENTITY_KIND_LABEL_KEYS[current.target.kind]) : null;
  };
  onCleanup(() => linkController.dispose());

  function activate(pinned = false) {
    claimWidgetSlot(
      props.messageId,
      () => {
        if (!isExpandedSnapshot) setActive(false);
      },
      pinned,
    );
    setActive(true);
  }

  function postMountToFrame(
    rawHtml: string | null,
    loaded: LoadedWidgetAssets | null,
    theme: ResolvedTheme,
  ) {
    const target = frameRef?.contentWindow;
    if (
      rawHtml === null ||
      loaded === null ||
      !target ||
      frameMounted ||
      window.location.origin === "null"
    )
      return;
    frameMounted = true;
    target.postMessage(
      {
        neha: "mount",
        html: rawHtml,
        baseCss: loaded.baseCss,
        libStyles: loaded.libStyles,
        libScripts: loaded.libScripts,
        resolvedTheme: theme,
        locale: untrack(currentLocale),
      },
      window.location.origin,
    );
  }

  // Keep height hint aligned when the card prop updates.
  createEffect(
    () => parsed()?.input.height,
    (nextHeight) => {
      setHeight(clampWidgetHeight(nextHeight));
    },
  );

  // Sync reactive theme into the sandboxed widget.
  createEffect(
    () => ({ isActive: active(), theme: resolvedTheme() }),
    ({ isActive, theme }) => {
      latestTheme = theme;
      if (!isActive) return;
      if (frameMounted && frameRef?.contentWindow) {
        frameRef.contentWindow.postMessage({ neha: "widget-theme", theme }, window.location.origin);
      }
    },
  );

  // Auto-activate when scrolled into view (or immediately when IntersectionObserver
  // is unavailable in headless/test environments).
  createEffect(
    () => ({ id: props.messageId, hasRef: parsed() !== null }),
    ({ id, hasRef }) => {
      if (!hasRef) return;
      if (typeof IntersectionObserver !== "function" || !containerRef) {
        activate(isExpandedSnapshot);
        return () => releaseWidgetSlot(id);
      }
      const observer = new IntersectionObserver(
        (entries) => {
          if (entries.some((entry) => entry.isIntersecting)) {
            activate(isExpandedSnapshot);
          }
        },
        { rootMargin: "200px 0px" },
      );
      observer.observe(containerRef);
      return () => {
        observer.disconnect();
        releaseWidgetSlot(id);
      };
    },
  );

  // Pin pool slot and register LIFO Escape handler while expanded fullscreen.
  createEffect(
    () => ({ id: props.messageId, isExpanded: expanded() }),
    ({ id, isExpanded }) => {
      isExpandedSnapshot = isExpanded;
      pinWidgetSlot(id, isExpanded);
      if (!isExpanded) return;
      return openShortcutLayer({
        id: `widget:${id}`,
        close: closeExpanded,
      });
    },
  );

  // While expanded, the full-screen dialog holds the keyboard and covers the
  // rest of the client. Cover from the card's host container rather than the
  // section: the scrim is the section's sibling and must stay clickable to
  // close the view. Same-parent siblings (such as MessageActions or Markdown)
  // and the Roster outside `.main` are covered too because the dialog spans
  // the whole viewport.
  createEffect(
    () => expanded(),
    (isExpanded) => {
      if (!isExpanded) return;
      const releaseFocus = holdFocusIn({
        panel: () => containerRef,
        fallback: () => expandButtonRef,
      });
      const host = containerRef?.parentElement;
      const restoreSiblings = coverSiblingsOf(host, document.body);
      const coveredSiblings: Element[] = [];
      if (host) {
        for (const sibling of [...host.children]) {
          if (
            sibling === containerRef ||
            sibling.hasAttribute("data-widget-scrim") ||
            sibling.hasAttribute("inert")
          ) {
            continue;
          }
          sibling.setAttribute("inert", "");
          coveredSiblings.push(sibling);
        }
      }
      return () => {
        releaseFocus();
        restoreSiblings();
        for (const sibling of coveredSiblings) sibling.removeAttribute("inert");
      };
    },
  );

  // Fetch widget HTML and cached offline assets once active.
  createEffect(
    () => ({
      ref: parsed(),
      isActive: active(),
      retry: attempt(),
    }),
    ({ ref, isActive }) => {
      if (!ref || !isActive) return;
      const controller = new AbortController();
      setLoading(true);
      setLoadError(false);
      Promise.all([loadWidgetHtml(ref.file, controller.signal), loadWidgetAssets(ref.input)])
        .then(([rawHtml, loadedAssets]) => {
          if (controller.signal.aborted) return;
          latestHtml = rawHtml;
          latestAssets = loadedAssets;
          setHtml(rawHtml);
          setAssets(loadedAssets);
          setLoading(false);
        })
        .catch(() => {
          if (controller.signal.aborted) return;
          setLoading(false);
          setLoadError(true);
        });
      return () => controller.abort();
    },
  );

  // Trigger mount if HTML/assets finish loading after widget-ready arrived.
  createEffect(
    () => ({
      readyHtml: html(),
      readyAssets: assets(),
      theme: resolvedTheme(),
      seq: reloadSeq(),
    }),
    ({ readyHtml, readyAssets, theme }) => {
      latestHtml = readyHtml;
      latestAssets = readyAssets;
      latestTheme = theme;
      postMountToFrame(readyHtml, readyAssets, theme);
    },
  );

  // Listen to messages relayed by the sandbox proxy frame.
  createEffect(
    () => active() && !loadError() && !navigated(),
    (isActive) => {
      if (!isActive || typeof window === "undefined") return;
      const onMessage = (event: MessageEvent) => {
        if (
          event.origin === "null" ||
          event.origin !== window.location.origin ||
          !frameRef?.contentWindow ||
          event.source !== frameRef.contentWindow
        )
          return;
        const data = event.data as Record<string, unknown> | null;
        if (!data || typeof data !== "object") return;

        if (data.neha === "widget-ready") {
          frameMounted = false;
          postMountToFrame(latestHtml, latestAssets, latestTheme);
          return;
        }
        if (data.neha === "widget-escape") {
          if (isExpandedSnapshot) closeExpanded();
          return;
        }
        if (data.neha === "widget-navigation") {
          setNavigated(true);
          return;
        }
        if (data.neha === "widget-message") {
          handleWidgetMessage(data.payload as SandboxPayload | null);
        }
      };
      window.addEventListener("message", onMessage);
      return () => {
        window.removeEventListener("message", onMessage);
        frameRef = undefined;
        frameMounted = false;
        if (copyTimer !== undefined) clearTimeout(copyTimer);
      };
    },
  );

  function handleWidgetMessage(payload: SandboxPayload | null) {
    if (!payload || typeof payload !== "object") return;
    switch (payload.type) {
      case "resize": {
        if (isExpandedSnapshot) break;
        if (typeof payload.height === "number" && Number.isFinite(payload.height)) {
          setHeight(clampWidgetHeight(payload.height, MAX_WIDGET_DISPLAY_HEIGHT));
        }
        break;
      }
      case "propose-message": {
        if (!props.onSend && !props.onPrompt) return;
        if (typeof payload.text !== "string") return;
        const cleaned = payload.text.trim().slice(0, MAX_PROPOSED_MESSAGE_CHARS);
        if (cleaned === "") return;
        setProposalError(false);
        setProposedText(cleaned);
        break;
      }
      case "copy": {
        if (typeof payload.text !== "string") return;
        if (payload.text.length > MAX_WIDGET_COPY_CHARS) return;
        if (
          typeof navigator !== "undefined" &&
          "userActivation" in navigator &&
          navigator.userActivation &&
          !navigator.userActivation.isActive
        ) {
          return;
        }
        const text = payload.text;
        if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
          void navigator.clipboard
            .writeText(text)
            .then(() => {
              setCopiedNotice(true);
              if (copyTimer !== undefined) clearTimeout(copyTimer);
              copyTimer = setTimeout(() => setCopiedNotice(false), 1800);
            })
            .catch(() => {});
        }
        break;
      }
      case "download": {
        const meta = safeWidgetDownloadMeta(payload.filename);
        if (meta === null || typeof payload.content !== "string") return;
        const bytes = new TextEncoder().encode(payload.content);
        if (bytes.byteLength > MAX_WIDGET_DOWNLOAD_BYTES) return;
        setPendingDownload({ filename: meta.filename, mime: meta.mime, bytes });
        break;
      }
      case "open-link": {
        linkController.handleLink(payload.url);
        break;
      }
      case "runtime-error": {
        setRuntimeError(true);
        break;
      }
      default:
        break;
    }
  }

  function showExportError(error: unknown) {
    setExportError(t(error instanceof ClientDownloadTooLarge ? error.key : "widget.exportFailed"));
  }

  async function handlePromote() {
    if (promoting() || promoted() !== null) return;
    setPromoting(true);
    setPromoteError(false);
    try {
      const result = await promoteWidgetToPage(props.messageId);
      setPromoted(result);
    } catch {
      setPromoteError(true);
    } finally {
      setPromoting(false);
    }
  }

  async function handleExportHtml() {
    const ref = parsed();
    if (!ref) return;
    setExportError(null);
    try {
      const [rawHtml, loaded, shim] = await Promise.all([
        latestHtml !== null ? Promise.resolve(latestHtml) : loadWidgetHtml(ref.file),
        latestAssets !== null ? Promise.resolve(latestAssets) : loadWidgetAssets(ref.input),
        loadStandaloneShim().catch(() => ""),
      ]);
      const standalone = assembleExportHtml(rawHtml, ref.input, loaded, shim);
      await downloadClientFile(
        new Blob([standalone], { type: "text/html;charset=utf-8" }),
        widgetExportFilename(ref.input.title),
      );
    } catch (error) {
      showExportError(error);
    }
  }

  async function handleSendProposal() {
    const text = proposedText();
    if (!text || sendingProposal() || !props.onSend) return;
    setSendingProposal(true);
    setProposalError(false);
    try {
      const outcome = await props.onSend(text);
      if (outcome === "failed") {
        setProposalError(true);
      } else {
        setProposedText(null);
      }
    } catch {
      setProposalError(true);
    } finally {
      setSendingProposal(false);
    }
  }

  function handleEditProposal() {
    const text = proposedText();
    if (!text) return;
    props.onPrompt?.(text);
    setProposedText(null);
    setProposalError(false);
  }

  function handleReload() {
    frameMounted = false;
    linkController.reset();
    setNavigated(false);
    setRuntimeError(false);
    setReloadSeq((seq) => seq + 1);
  }

  return (
    <Show when={parsed()} fallback={<CardPlaceholder kind={props.card.kind} />}>
      {(ref) => (
        <>
          <Show when={expanded()}>
            <div
              class="widget-card__scrim"
              data-widget-scrim=""
              aria-hidden="true"
              onClick={closeExpanded}
            />
          </Show>
          {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: aria-modal is set only alongside role="dialog" while expanded. */}
          <section
            ref={(el) => {
              containerRef = el;
            }}
            class={`widget-card${expanded() ? " widget-card--expanded" : ""}`}
            role={expanded() ? "dialog" : undefined}
            aria-modal={expanded() ? "true" : undefined}
            aria-label={ref().input.title}
          >
            <header class="widget-card__head">
              <div class="widget-card__title-wrap">
                <span class="widget-card__title">{ref().input.title}</span>
                <Show when={copiedNotice()}>
                  <span class="widget-card__status" role="status">
                    {t("widget.copied")}
                  </span>
                </Show>
              </div>
              <div class="widget-card__actions">
                <Show when={props.canPromote !== false}>
                  <Show
                    when={promoted()}
                    fallback={
                      <IconButton
                        icon="file"
                        size="xs"
                        variant="quiet"
                        label={t("widget.savePage")}
                        loading={promoting()}
                        onClick={() => void handlePromote()}
                      />
                    }
                  >
                    {(saved) => (
                      <span class="widget-card__saved">
                        <Icon name="check" size="xs" />
                        <span>{t("widget.savedPage")}</span>
                        <Show when={props.onOpenPage}>
                          {(openPage) => (
                            <Button
                              variant="link"
                              size="sm"
                              onClick={() => {
                                if (expanded()) setExpanded(false);
                                openPage()(saved().page);
                              }}
                            >
                              {t("widget.openPage")}
                            </Button>
                          )}
                        </Show>
                      </span>
                    )}
                  </Show>
                </Show>
                <IconButton
                  icon="download"
                  size="xs"
                  variant="quiet"
                  label={t("widget.exportHtml")}
                  onClick={() => void handleExportHtml()}
                />
                <IconButton
                  ref={(el) => {
                    expandButtonRef = el;
                  }}
                  icon={expanded() ? "collapse" : "expand"}
                  size="xs"
                  variant="quiet"
                  label={expanded() ? t("widget.collapse") : t("widget.expand")}
                  ariaExpanded={expanded()}
                  onClick={() => {
                    if (expanded()) {
                      closeExpanded();
                    } else {
                      openExpanded();
                    }
                  }}
                />
              </div>
            </header>

            <div
              class="widget-card__viewport"
              style={expanded() ? undefined : { height: `${height()}px` }}
            >
              <Show
                when={active()}
                fallback={
                  <div class="widget-card__dehydrated">
                    <Show when={ref().input.description}>
                      {(desc) => <p class="widget-card__desc">{desc()}</p>}
                    </Show>
                    <Button variant="quiet" size="sm" onClick={() => activate(false)}>
                      {t("widget.load")}
                    </Button>
                  </div>
                }
              >
                <Show when={loading()}>
                  <p class="widget-card__notice" role="status">
                    {t("widget.loading")}
                  </p>
                </Show>
                <Show when={loadError()}>
                  <div class="widget-card__notice">
                    <span>{t("widget.loadFailed")}</span>
                    <Button
                      variant="quiet"
                      size="sm"
                      onClick={() => setAttempt((count) => count + 1)}
                    >
                      {t("widget.retry")}
                    </Button>
                  </div>
                </Show>
                <Show when={navigated()}>
                  <div class="widget-card__notice" role="alert">
                    <span>{t("widget.navigated")}</span>
                    <Button variant="quiet" size="sm" onClick={handleReload}>
                      {t("widget.reload")}
                    </Button>
                  </div>
                </Show>
                <Show when={!loadError() && !navigated()}>
                  <iframe
                    ref={(el) => {
                      frameRef = el;
                    }}
                    class="widget-card__frame"
                    src={`${WIDGET_SANDBOX_URL}?r=${reloadSeq()}`}
                    title={ref().input.title}
                  />
                </Show>
              </Show>
            </div>

            <Show when={runtimeError() || promoteError() || exportError()}>
              <p class="widget-card__error" role="alert">
                {promoteError()
                  ? t("widget.savePageFailed")
                  : (exportError() ?? t("widget.runtimeError"))}
              </p>
            </Show>

            <Show when={proposedText()}>
              {(proposal) => (
                <section class="widget-card__proposal" aria-label={t("widget.propose.title")}>
                  <div class="widget-card__proposal-copy">
                    <span class="widget-card__proposal-label">{t("widget.propose.title")}</span>
                    <p class="widget-card__proposal-text">{proposal()}</p>
                    <Show when={proposalError()}>
                      <span class="widget-card__error" role="alert">
                        {t("widget.propose.failed")}
                      </span>
                    </Show>
                  </div>
                  <div class="widget-card__proposal-actions">
                    <Show when={props.onSend}>
                      <Button
                        variant="primary"
                        size="sm"
                        loading={sendingProposal()}
                        onClick={() => void handleSendProposal()}
                      >
                        {t("widget.propose.send")}
                      </Button>
                    </Show>
                    <Show when={props.onPrompt}>
                      <Button
                        variant={props.onSend ? "quiet" : "primary"}
                        size="sm"
                        disabled={sendingProposal()}
                        onClick={handleEditProposal}
                      >
                        {t("widget.propose.edit")}
                      </Button>
                    </Show>
                    <Button
                      variant="ghost"
                      size="sm"
                      disabled={sendingProposal()}
                      onClick={() => {
                        setProposedText(null);
                        setProposalError(false);
                      }}
                    >
                      {t("widget.propose.dismiss")}
                    </Button>
                  </div>
                </section>
              )}
            </Show>

            <WidgetLinkBar
              pending={linkController.pending()}
              notice={linkController.unavailable() ? t("widget.openLink.unavailable") : null}
              entityLabel={linkEntityLabel()}
              labels={{
                get title() {
                  return t("widget.openLink.title");
                },
                get open() {
                  return t("widget.openLink.open");
                },
                get dismiss() {
                  return t("widget.propose.dismiss");
                },
              }}
              onConfirmEntity={linkController.confirmEntity}
              onOpenExternal={linkController.dismiss}
              onDismiss={linkController.dismiss}
            />

            <Show when={pendingDownload()}>
              {(download) => (
                <section class="widget-card__proposal" aria-label={t("widget.download.title")}>
                  <div class="widget-card__proposal-copy">
                    <span class="widget-card__proposal-label">{t("widget.download.title")}</span>
                    <p class="widget-card__proposal-text widget-card__proposal-mono">
                      {`${escapeControls(download().filename)} (${byteSize(download().bytes.byteLength)})`}
                    </p>
                  </div>
                  <div class="widget-card__proposal-actions">
                    <Button
                      variant="primary"
                      size="sm"
                      onClick={() => {
                        const current = download();
                        setExportError(null);
                        const blob = new Blob([current.bytes], { type: current.mime });
                        void downloadClientFile(blob, current.filename).catch(showExportError);
                        setPendingDownload(null);
                      }}
                    >
                      {t("widget.download.confirm")}
                    </Button>
                    <Button variant="ghost" size="sm" onClick={() => setPendingDownload(null)}>
                      {t("widget.propose.dismiss")}
                    </Button>
                  </div>
                </section>
              )}
            </Show>
          </section>
        </>
      )}
    </Show>
  );
}
