import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, createUniqueId, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { firstFocusable, holdFocusIn } from "@/shared/lib/focusTrap";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";

// Docking changes the same surface's bounds and keyboard ownership. Replacing
// its children here would discard a manual add draft or a pending sign-in.
export default function LibraryFrame(props: {
  title: string;
  nested: boolean;
  added: boolean;
  mobile: boolean;
  onManualAdd: () => void;
  onBack: () => void;
  onClose: () => void;
  children: JSX.Element;
}) {
  const [expanded, setExpanded] = createSignal(false);
  const floating = () => !props.mobile && !expanded();
  const titleId = createUniqueId();
  const opener = document.activeElement;
  let panel: HTMLDivElement | undefined;
  let scroll: HTMLDivElement | undefined;

  createEffect(
    () => floating(),
    (modal) => {
      if (!modal) return;
      return holdFocusIn({ panel: () => panel, fallback: () => firstFocusable(panel) });
    },
  );

  createEffect(
    () => [props.nested, props.added] as const,
    ([nested, added]) => {
      if (scroll) scroll.scrollTop = 0;
      queueMicrotask(() => {
        if (!panel?.isConnected || panel.contains(document.activeElement)) return;
        const target =
          nested || added
            ? panel.querySelector<HTMLElement>("[data-plugins-back]")
            : panel.querySelector<HTMLElement>('input[type="search"]');
        (props.mobile ? panel : (target ?? panel)).focus({ preventScroll: true });
      });
    },
  );

  createEffect(
    () => undefined,
    () => {
      // Escape pops a shortcut layer before calling it. A step back inside
      // Plugins still leaves this surface open for the next press.
      const layer = {
        id: "plugins",
        close: () => {
          if (props.nested || props.added) release = openShortcutLayer(layer);
          props.onBack();
        },
      };
      let release = openShortcutLayer(layer);
      return () => {
        release();
        // Wait for the dialog and its focus trap to leave the document first.
        queueMicrotask(() => {
          if (
            document.activeElement === document.body &&
            opener instanceof HTMLElement &&
            opener.isConnected
          )
            opener.focus();
        });
      };
    },
  );

  const resizeLabel = () => t(expanded() ? "plugins.collapse" : "plugins.expand");
  return (
    <div
      class={`library-layer${floating() ? " library-layer--floating" : ""}`}
      onPointerDown={(event) => {
        if (floating() && event.currentTarget === event.target) props.onClose();
      }}
    >
      {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: only the floating dialog is modal. */}
      <div
        ref={panel}
        class={`library-frame${props.nested ? " library-frame--read" : ""}`}
        role={floating() ? "dialog" : "main"}
        aria-modal={floating() ? "true" : undefined}
        aria-labelledby={titleId}
        data-focus-owner={titleId}
        tabindex={-1}
      >
        <header class="library__head">
          <div class="library__head-inner">
            <Show when={props.nested || props.added || !floating()}>
              <button
                class="icon-btn page__back"
                type="button"
                title={t("common.back")}
                onClick={props.onBack}
                aria-label={t("common.back")}
                data-plugins-back
              >
                <Icon name="chevron-left" size="sm" />
              </button>
            </Show>
            <h1 id={titleId}>{props.title}</h1>
            <Show when={props.added && !props.nested}>
              <button
                class="btn btn--ghost btn--sm"
                type="button"
                data-plugins-manual-add
                onClick={props.onManualAdd}
              >
                <Icon name="plus" size="sm" />
                {t("plugins.manual.add")}
              </button>
            </Show>
            <Show when={!props.mobile}>
              <button
                class="icon-btn"
                type="button"
                title={resizeLabel()}
                aria-label={resizeLabel()}
                data-plugins-resize
                onClick={() => setExpanded(!expanded())}
              >
                <Icon name={expanded() ? "collapse" : "expand"} />
              </button>
            </Show>
            <Show when={floating()}>
              <button
                class="icon-btn"
                type="button"
                aria-label={t("common.close")}
                title={t("common.close")}
                data-plugins-close
                onClick={props.onClose}
              >
                <Icon name="x" />
              </button>
            </Show>
          </div>
        </header>
        <div ref={scroll} class="library-scroll">
          <div class="library-scroll__column">{props.children}</div>
        </div>
      </div>
    </div>
  );
}
