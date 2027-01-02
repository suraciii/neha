import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { type ResolvedTheme, resolvedTheme } from "@/shared/lib/interaction";
import CodeBlock from "./CodeBlock";
import type { MarkdownDiagram } from "./MermaidBlock";
import VisualFrame from "./VisualFrame";
import type { ChartTooltipState } from "./vegaRenderer";
import { sanitizeVegaLiteSource } from "./vegaSanitize";

export interface VegaChartBlockProps {
  code: string;
  lang?: string | null;
  onExpandDiagram?: (diagram: MarkdownDiagram) => void;
}

type VegaRendererModule = typeof import("./vegaRenderer");

let vegaModule: VegaRendererModule | null = null;
let vegaLoader: Promise<VegaRendererModule> | null = null;

function loadVegaRenderer(): Promise<VegaRendererModule> {
  if (!vegaLoader) {
    vegaLoader = import("./vegaRenderer")
      .then((mod) => {
        vegaModule = mod;
        return mod;
      })
      .catch((err) => {
        vegaLoader = null;
        throw err;
      });
  }
  return vegaLoader;
}

interface VegaStageProps {
  spec: Record<string, unknown>;
  mod: VegaRendererModule;
  onError: () => void;
  onRenderState?: (ready: boolean) => void;
}

function isCoarsePointer(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(pointer: coarse)").matches
  );
}

function showTapTooltip(target: Element, clientX: number, clientY: number): boolean {
  if (!tapTooltipItem(target)) return false;
  if (!Number.isFinite(clientX) || !Number.isFinite(clientY)) return false;
  const event =
    typeof PointerEvent === "function"
      ? new PointerEvent("pointermove", {
          bubbles: true,
          clientX,
          clientY,
          pointerType: "touch",
        })
      : new MouseEvent("pointermove", { bubbles: true, clientX, clientY });
  target.dispatchEvent(event);
  return true;
}

function tapTooltipItem(target: Element): { tooltip?: unknown } | null {
  const item = (target as Element & { __data__?: { tooltip?: unknown } }).__data__;
  return item && item.tooltip != null ? item : null;
}

function VegaStage(props: VegaStageProps) {
  const [tooltip, setTooltip] = createSignal<ChartTooltipState | null>(null);
  const [host, setHost] = createSignal<HTMLDivElement | null>(null);
  const [tipEl, setTipEl] = createSignal<HTMLDivElement | null>(null);
  let activeTap: Element | null = null;
  let activeTapX = 0;
  let activeTapY = 0;
  let lastTooltip: ChartTooltipState | null = null;

  const clearTooltip = () => {
    activeTap = null;
    lastTooltip = null;
    setTooltip(null);
  };

  createEffect(
    () => ({
      spec: props.spec,
      mod: props.mod,
      container: host(),
      theme: resolvedTheme(),
    }),
    ({ spec, mod, container, theme }) => {
      if (!container) return;
      let canceled = false;
      activeTap = null;
      lastTooltip = null;
      container.addEventListener("mouseleave", clearTooltip);
      const onChartClick = (event: MouseEvent) => {
        if (!isCoarsePointer()) return;
        const target = event.target instanceof Element ? event.target : null;
        const tooltipOpen = lastTooltip !== null;
        if (!target || !container.contains(target) || !tapTooltipItem(target)) {
          if (!tooltipOpen) return;
          event.preventDefault();
          event.stopPropagation();
          clearTooltip();
          return;
        }
        const samePoint =
          activeTap === target &&
          Math.abs(event.clientX - activeTapX) <= 8 &&
          Math.abs(event.clientY - activeTapY) <= 8;
        if (samePoint) {
          event.preventDefault();
          event.stopPropagation();
          clearTooltip();
          return;
        }
        if (!showTapTooltip(target, event.clientX, event.clientY)) {
          if (!tooltipOpen) return;
          event.preventDefault();
          event.stopPropagation();
          clearTooltip();
          return;
        }
        if (lastTooltip === null) {
          if (!tooltipOpen) return;
          event.preventDefault();
          event.stopPropagation();
          clearTooltip();
          return;
        }
        event.preventDefault();
        event.stopPropagation();
        activeTap = target;
        activeTapX = event.clientX;
        activeTapY = event.clientY;
      };
      container.addEventListener("click", onChartClick);

      let handle: ReturnType<VegaRendererModule["createVegaLiteChart"]> | null = null;
      try {
        handle = mod.createVegaLiteChart(container, spec, theme, (next) => {
          if (canceled) return;
          lastTooltip = next;
          if (next === null) activeTap = null;
          setTooltip(next);
        });
      } catch {
        container.removeEventListener("mouseleave", clearTooltip);
        container.removeEventListener("click", onChartClick);
        props.onError();
        return;
      }

      void handle.ready
        .then(() => {
          if (!canceled) props.onRenderState?.(true);
        })
        .catch(() => {
          if (!canceled) props.onError();
        });

      return () => {
        canceled = true;
        activeTap = null;
        lastTooltip = null;
        container.removeEventListener("mouseleave", clearTooltip);
        container.removeEventListener("click", onChartClick);
        handle?.finalize();
        setTooltip(null);
        props.onRenderState?.(false);
      };
    },
  );

  // A tap outside the chart container closes an open tooltip: mobile browsers
  // do not emit `mouseleave` when the pointer lifts over surrounding prose.
  createEffect(
    () => tooltip() !== null,
    (open) => {
      if (!open) return;
      const onDocumentPointerDown = (event: Event) => {
        const container = host();
        const target = event.target;
        if (container && target instanceof Node && container.contains(target)) return;
        clearTooltip();
      };
      document.addEventListener("pointerdown", onDocumentPointerDown, true);
      return () => document.removeEventListener("pointerdown", onDocumentPointerDown, true);
    },
  );

  const tooltipStyle = createMemo(() => {
    const tip = tooltip();
    const el = host();
    if (!tip) return undefined;
    const tipNode = tipEl();
    const tipWidth = tipNode?.offsetWidth || 180;
    const tipHeight = tipNode?.offsetHeight || 48;

    const stage = el?.closest(".md-visual__stage");
    const stageStyle =
      stage && typeof getComputedStyle === "function" ? getComputedStyle(stage) : null;
    const stagePadX = stageStyle
      ? (Number.parseFloat(stageStyle.paddingLeft) || 0) +
        (Number.parseFloat(stageStyle.paddingRight) || 0)
      : 0;
    const visibleLeft = stage ? stage.scrollLeft : 0;
    const visibleWidth = stage
      ? Math.max(0, stage.clientWidth - stagePadX)
      : (el?.clientWidth ?? 0);
    const visibleRight = visibleLeft + visibleWidth;
    const chartHeight = el?.clientHeight ?? 0;

    let left = tip.x + 12;
    if (visibleWidth > 0) {
      if (left + tipWidth > visibleRight - 8) {
        left = tip.x - 12 - tipWidth;
      }
      const maxLeft = Math.max(visibleLeft + 8, visibleRight - tipWidth - 8);
      left = Math.max(visibleLeft + 8, Math.min(left, maxLeft));
    } else {
      left = Math.max(8, left);
    }

    let top = tip.y + 12;
    if (chartHeight > 0) {
      if (top + tipHeight > chartHeight - 8) {
        top = tip.y - 12 - tipHeight;
      }
      const maxTop = Math.max(8, chartHeight - tipHeight - 8);
      top = Math.max(8, Math.min(top, maxTop));
    } else {
      top = Math.max(8, top);
    }

    return {
      left: `${Math.round(left)}px`,
      top: `${Math.round(top)}px`,
    };
  });

  return (
    <div class="md-visual__chart-wrap">
      <div class="md-visual__chart" ref={(el) => setHost(el)} />
      <Show when={tooltip()}>
        {(tip) => (
          <div
            class="md-visual__tooltip"
            role="tooltip"
            ref={(el) => setTipEl(el)}
            style={tooltipStyle()}
          >
            <For each={tip().entries}>
              {(row) => (
                <div class="md-visual__tooltip-row">
                  <Show when={row.label !== ""}>
                    <span class="md-visual__tooltip-key">{row.label}</span>
                  </Show>
                  <span class="md-visual__tooltip-val">{row.value}</span>
                </div>
              )}
            </For>
          </div>
        )}
      </Show>
    </div>
  );
}

/**
 * Renders a fenced `vega-lite` / `vegalite` JSON spec via Vega's AST interpreter
 * and SVG renderer under Neha's strict CSP. Pre-sanitizes synchronously so
 * malformed or blocked specs fall back to `CodeBlock` without loading Vega.
 */
export default function VegaChartBlock(props: VegaChartBlockProps) {
  const sanitized = createMemo(() => sanitizeVegaLiteSource(props.code));
  const [renderer, setRenderer] = createSignal<VegaRendererModule | null>(vegaModule);
  const [failed, setFailed] = createSignal(false);
  const [chartReady, setChartReady] = createSignal(false);
  let frameEl: HTMLDivElement | null = null;

  createEffect(
    () => ({ entry: sanitized(), loaded: renderer() !== null }),
    ({ entry, loaded }) => {
      if (entry === null) {
        setFailed(true);
        return;
      }
      setFailed(false);
      if (loaded) return;
      let active = true;
      void loadVegaRenderer()
        .then((mod) => {
          if (active) setRenderer(() => mod);
        })
        .catch(() => {
          if (active) setFailed(true);
        });
      return () => {
        active = false;
      };
    },
  );

  const ready = createMemo(() => {
    const entry = sanitized();
    const mod = renderer();
    if (failed() || entry === null || mod === null) return null;
    return { entry, mod };
  });

  const title = () => ready()?.entry.title || t("chat.markdown.chart");

  const serializeDiagram = (): MarkdownDiagram | null => {
    if (!chartReady()) return null;
    const svg = frameEl?.querySelector<SVGSVGElement>(".md-visual__chart svg");
    if (!svg) return null;
    try {
      const clone = svg.cloneNode(true) as SVGSVGElement;
      if (!clone.hasAttribute("xmlns")) {
        clone.setAttribute("xmlns", "http://www.w3.org/2000/svg");
      }
      // The live chart sits on Neha's surface; an exported SVG opened in the
      // dark FileLightbox needs the same opaque backdrop to stay readable.
      const backdrop = document.createElementNS("http://www.w3.org/2000/svg", "rect");
      backdrop.setAttribute("width", "100%");
      backdrop.setAttribute("height", "100%");
      backdrop.setAttribute("fill", readSurfaceColor(frameEl, resolvedTheme()));
      clone.insertBefore(backdrop, clone.firstChild);
      const outer =
        typeof XMLSerializer === "function"
          ? new XMLSerializer().serializeToString(clone)
          : clone.outerHTML;
      if (!outer) return null;
      const width = readSvgDimension(svg, "width");
      const height = readSvgDimension(svg, "height");
      if (!(width > 0) || !(height > 0)) return null;
      return {
        src: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(outer)}`,
        width,
        height,
        title: title(),
      };
    } catch {
      return null;
    }
  };

  return (
    <Show when={ready()} fallback={<CodeBlock code={props.code} lang={props.lang} />}>
      {(state) => (
        <VisualFrame
          kind="vega-lite"
          title={title()}
          code={props.code}
          ref={(el) => {
            frameEl = el;
          }}
          onExpand={
            props.onExpandDiagram
              ? () => {
                  const diagram = serializeDiagram();
                  if (diagram) props.onExpandDiagram?.(diagram);
                }
              : undefined
          }
        >
          <VegaStage
            spec={state().entry.spec}
            mod={state().mod}
            onError={() => setFailed(true)}
            onRenderState={(next) => setChartReady(next)}
          />
        </VisualFrame>
      )}
    </Show>
  );
}

function readSurfaceColor(scopeEl: Element | null, theme: ResolvedTheme): string {
  const fallback = theme === "dark" ? "#1a1a1a" : "#ffffff";
  if (typeof document === "undefined" || typeof getComputedStyle !== "function") {
    return fallback;
  }
  const target = scopeEl?.isConnected ? scopeEl : document.documentElement;
  const value = getComputedStyle(target).getPropertyValue("--raised").trim();
  return value || fallback;
}

function readSvgDimension(svg: SVGSVGElement, attr: "width" | "height"): number {
  const raw = svg.getAttribute(attr);
  const parsed = raw === null ? Number.NaN : Number.parseFloat(raw);
  if (Number.isFinite(parsed) && parsed > 0) return parsed;
  const rect = svg.getBoundingClientRect();
  return attr === "width" ? rect.width : rect.height;
}
