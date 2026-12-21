import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { resolvedTheme } from "@/shared/lib/interaction";
import CodeBlock from "./CodeBlock";
import VisualFrame from "./VisualFrame";
import type { ChartTooltipState } from "./vegaRenderer";
import { sanitizeVegaLiteSource } from "./vegaSanitize";

export interface VegaChartBlockProps {
  code: string;
  lang?: string | null;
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
}

function VegaStage(props: VegaStageProps) {
  const [tooltip, setTooltip] = createSignal<ChartTooltipState | null>(null);
  const [host, setHost] = createSignal<HTMLDivElement | null>(null);
  const [tipEl, setTipEl] = createSignal<HTMLDivElement | null>(null);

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
      const clearTooltip = () => setTooltip(null);
      container.addEventListener("mouseleave", clearTooltip);

      let handle: ReturnType<VegaRendererModule["createVegaLiteChart"]> | null = null;
      try {
        handle = mod.createVegaLiteChart(container, spec, theme, (next) => {
          if (!canceled) setTooltip(next);
        });
      } catch {
        container.removeEventListener("mouseleave", clearTooltip);
        props.onError();
        return;
      }

      void handle.ready.catch(() => {
        if (!canceled) props.onError();
      });

      return () => {
        canceled = true;
        container.removeEventListener("mouseleave", clearTooltip);
        handle?.finalize();
        setTooltip(null);
      };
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

  return (
    <Show when={ready()} fallback={<CodeBlock code={props.code} lang={props.lang} />}>
      {(state) => (
        <VisualFrame
          kind="vega-lite"
          title={state().entry.title || t("chat.markdown.chart")}
          code={props.code}
        >
          <VegaStage spec={state().entry.spec} mod={state().mod} onError={() => setFailed(true)} />
        </VisualFrame>
      )}
    </Show>
  );
}
