import { createEffect, createMemo, createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { resolvedTheme } from "@/shared/lib/interaction";
import CodeBlock from "./CodeBlock";
import type { RenderedMermaid } from "./mermaidRenderer";
import { validateMermaidSource } from "./mermaidSanitize";
import VisualFrame from "./VisualFrame";

export interface MermaidBlockProps {
  code: string;
  lang?: string | null;
  onExpandDiagram?: (diagram: MarkdownDiagram) => void;
}

export interface MarkdownDiagram {
  src: string;
  width: number;
  height: number;
  title: string;
}

type MermaidRendererModule = typeof import("./mermaidRenderer");

let mermaidLoader: Promise<MermaidRendererModule> | null = null;
function loadMermaidRenderer(): Promise<MermaidRendererModule> {
  if (!mermaidLoader) {
    mermaidLoader = import("./mermaidRenderer").catch((err) => {
      mermaidLoader = null;
      throw err;
    });
  }
  return mermaidLoader;
}

/**
 * Renders a fenced `mermaid` block as a sanitized `data:image/svg+xml` `<img>`
 * (zero `innerHTML`, zero external fonts, strict CSP compatible). Falls back
 * seamlessly to a regular `CodeBlock` while loading or when unsupported/invalid.
 */
export default function MermaidBlock(props: MermaidBlockProps) {
  const validSource = createMemo(() => validateMermaidSource(props.code));
  const [rendered, setRendered] = createSignal<RenderedMermaid | null>(null);
  const [failed, setFailed] = createSignal(false);
  let scopeEl: HTMLDivElement | null = null;
  const bindScope = (el: HTMLDivElement) => {
    scopeEl = el;
  };

  let generation = 0;

  createEffect(
    () => ({ source: validSource(), theme: resolvedTheme() }),
    ({ source, theme }) => {
      const current = ++generation;
      if (source === null) {
        setRendered(null);
        setFailed(true);
        return;
      }
      setFailed(false);
      void loadMermaidRenderer()
        .then((mod) => {
          if (current !== generation) return;
          const next = mod.renderMermaidDiagram(source, theme, scopeEl);
          if (next === null) {
            setRendered(null);
            setFailed(true);
            return;
          }
          setRendered(next);
        })
        .catch(() => {
          if (current !== generation) return;
          setRendered(null);
          setFailed(true);
        });
      return () => {
        generation += 1;
      };
    },
  );

  return (
    <Show
      when={!failed() && rendered()}
      fallback={<CodeBlock code={props.code} lang={props.lang} ref={bindScope} />}
    >
      {(diagram) => (
        <VisualFrame
          kind="mermaid"
          title={t("chat.markdown.diagram")}
          code={props.code}
          onExpand={
            props.onExpandDiagram
              ? () =>
                  props.onExpandDiagram?.({
                    src: diagram().dataUri,
                    width: diagram().width,
                    height: diagram().height,
                    title: t("chat.markdown.diagram"),
                  })
              : undefined
          }
          ref={bindScope}
        >
          <img
            class="md-visual__img"
            src={diagram().dataUri}
            width={diagram().width}
            height={diagram().height}
            alt=""
          />
        </VisualFrame>
      )}
    </Show>
  );
}
