import type { JSX } from "@solidjs/web";
import { createEffect, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";

// One modal shell for Plugins: the shared DialogShell owns the portal, the
// focus trap, the inert background, the mobile sheet, and Escape. This frame
// only names the page's own head controls and keeps the scroll column focused
// as a plugin detail, Manual add, or the install flow replaces the list.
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
  let panel: HTMLDivElement | undefined;
  let scroll: HTMLDivElement | undefined;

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

  const initialFocus = () => {
    if (props.mobile) return panel;
    const target =
      props.nested || props.added
        ? panel?.querySelector<HTMLElement>("[data-plugins-back]")
        : panel?.querySelector<HTMLElement>('input[type="search"]');
    return target ?? panel;
  };

  return (
    <DialogShell
      size="lg"
      ariaLabel={props.title}
      closeLabel={t("common.close")}
      expandable={!props.mobile}
      expandLabel={t("plugins.expand")}
      collapseLabel={t("plugins.collapse")}
      inertSiblings
      class={`library-frame${props.nested ? " library-frame--read" : ""}`}
      headerStart={
        <Show when={props.nested || props.added || props.mobile}>
          <IconButton
            icon="chevron-left"
            label={t("common.back")}
            class="library__back"
            onClick={props.onBack}
            data-plugins-back=""
          />
        </Show>
      }
      headerContent={() => (
        <div class="library__head">
          <h1>{props.title}</h1>
        </div>
      )}
      headerActions={
        <Show when={props.added && !props.nested}>
          <Button variant="ghost" size="sm" data-plugins-manual-add="" onClick={props.onManualAdd}>
            <Icon name="plus" size="sm" />
            {t("plugins.manual.add")}
          </Button>
        </Show>
      }
      panelRef={(element) => {
        panel = element;
      }}
      closeRef={(element) => element.setAttribute("data-plugins-close", "")}
      expandRef={(element) => element.setAttribute("data-plugins-resize", "")}
      initialFocus={initialFocus}
      onEscape={() => {
        // A step back inside Plugins leaves this surface open for the next
        // press; the list itself closes on Escape.
        if (props.nested || props.added) {
          props.onBack();
          return false;
        }
        return true;
      }}
      onClose={props.onClose}
    >
      <div ref={scroll} class="library-scroll">
        <div class="library-scroll__column">{props.children}</div>
      </div>
    </DialogShell>
  );
}
