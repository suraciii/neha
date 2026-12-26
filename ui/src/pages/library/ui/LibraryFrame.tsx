import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import "./LibraryPage.css";

// One modal shell for Plugins: the shared DialogShell owns the portal, the
// focus trap, the inert background, the mobile sheet, and Escape. This frame
// names the page's own head controls: the list's title, a drill-down's parent
// Back, and the caller's trailing actions. The page itself owns scroll and
// focus restoration between its same-level surfaces.
export interface LibraryFrameProps {
  /** Accessible name of the dialog; names the surface actually on screen. */
  title: string;
  /** The list's visible title. Absent on a drill-down. */
  heading?: string;
  /** The parent a drill-down goes back to, shown beside the back chevron. */
  backLabel?: string;
  onBack?: () => void;
  /** Optional primary add action shown beside the trailing menu on the list. */
  onAdd?: () => void;
  addLabel?: string;
  /** Trailing header actions, such as the list's More menu. */
  menu?: { label: string; items: ActionMenuItem[] };
  nested?: boolean;
  mobile: boolean;
  onClose: () => void;
  onEscape?: () => boolean;
  scrollRef?: (element: HTMLDivElement) => void;
  children: JSX.Element;
}

export default function LibraryFrame(props: LibraryFrameProps) {
  let panel: HTMLDivElement | undefined;

  const initialFocus = () => {
    if (props.mobile) return panel;
    const target =
      props.backLabel !== undefined
        ? panel?.querySelector<HTMLElement>("[data-plugins-back]")
        : panel?.querySelector<HTMLElement>('input[type="search"]');
    return target ?? panel;
  };

  return (
    <DialogShell
      size="wide"
      ariaLabel={props.title}
      closeLabel={t("common.close")}
      expandable={!props.mobile}
      expandLabel={t("plugins.expand")}
      collapseLabel={t("plugins.collapse")}
      inertSiblings
      class={`library-frame${props.nested ? " library-frame--read" : ""}`}
      headerContent={() => (
        <div class="library__head">
          <Show when={props.backLabel}>
            {(label) => (
              <button
                type="button"
                class="library__return"
                data-plugins-back=""
                aria-label={label()}
                onClick={() => props.onBack?.()}
              >
                <Icon name="chevron-left" size="md" />
                <span>{label()}</span>
              </button>
            )}
          </Show>
          <Show when={props.heading}>{(heading) => <h1>{heading()}</h1>}</Show>
        </div>
      )}
      headerActions={
        <>
          <Show when={props.onAdd}>
            {(add) => (
              <IconButton
                icon="plus"
                class="library__add"
                label={props.addLabel ?? t("plugins.manual.add")}
                data-plugins-add=""
                onClick={add()}
              />
            )}
          </Show>
          <Show when={props.menu}>
            {(menu) => (
              <ActionMenu
                label={menu().label}
                actionClass="library__more"
                items={menu().items}
                onTrigger={(element) => element.setAttribute("data-plugins-more", "")}
              />
            )}
          </Show>
        </>
      }
      panelRef={(element) => {
        panel = element;
      }}
      closeRef={(element) => element.setAttribute("data-plugins-close", "")}
      expandRef={(element) => element.setAttribute("data-plugins-resize", "")}
      initialFocus={initialFocus}
      onEscape={() => props.onEscape?.() ?? true}
      onClose={props.onClose}
    >
      <div
        ref={(element) => {
          props.scrollRef?.(element);
        }}
        class="library-scroll"
      >
        <div class="library-scroll__column">{props.children}</div>
      </div>
    </DialogShell>
  );
}
