import type { JSX } from "@solidjs/web";
import { Portal } from "@solidjs/web";
import { createEffect, createSignal, createUniqueId, onCleanup, onSettled, Show } from "solid-js";

import { t } from "@/shared/i18n";
import {
  dataAttrs,
  firstFocusable,
  holdFocusIn,
  openShortcutLayer,
  registerModalLayer,
} from "@/shared/lib/interaction";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";
import "./DialogShell.css";

// The one modal shell with strictly monotonic sizes: compact (440px), medium
// (520px), large reading dialog (680px), and wide management surface
// (1000x720). Compact, medium, and large size to their content; large caps its
// height and becomes a near-full phone sheet.
export type DialogSize = "sm" | "md" | "lg" | "wide";

export interface DialogShellProps {
  title?: string;
  titleId?: string;
  /** The heading outside the shell that names this dialog, when the caller draws it in the body. */
  labelledBy?: string;
  ariaLabel?: string;
  closeLabel: string;
  /** Hide the corner Close: a surface that draws its own close control in the header (a palette's Cancel beside its field). */
  hideClose?: boolean;
  /** Show the header's expand/collapse control. */
  expandable?: boolean;
  /** Accessible label of the expand control (defaults to the shared copy). */
  expandLabel?: string;
  /** Accessible label of the collapse control (defaults to the shared copy). */
  collapseLabel?: string;
  size?: DialogSize;
  // A confirmation that interrupts the surface underneath may announce itself
  // as an alert dialog; every other surface keeps the dialog role.
  role?: "dialog" | "alertdialog";
  describedBy?: string;
  busy?: boolean;
  /** Override whether the header Close button is disabled (defaults to `busy`). */
  closeDisabled?: boolean;
  class?: string;
  layerClass?: string;
  bodyClass?: string;
  footerClass?: string;
  /** Skip the default padded `.dialog__body` wrapper when the caller owns its layout chrome. */
  rawBody?: boolean;
  /** Register an Escape shortcut layer (default true; pass false when a router already owns it). */
  escapeLayer?: boolean;
  /** Mark sibling elements of the dialog layer inert while open. */
  inertSiblings?: boolean;
  headerStart?: JSX.Element;
  headerContent?: () => JSX.Element;
  headerActions?: JSX.Element;
  customFooter?: JSX.Element;
  panelRef?: (element: HTMLDivElement) => void;
  closeRef?: (element: HTMLButtonElement) => void;
  expandRef?: (element: HTMLButtonElement) => void;
  cancelRef?: (element: HTMLButtonElement) => void;
  confirmRef?: (element: HTMLButtonElement) => void;
  initialFocus?: () => HTMLElement | undefined;
  restoreFocus?: HTMLElement | null | (() => HTMLElement | undefined);
  onClose: () => void;
  [key: `data-${string}`]: string | boolean | undefined;
  /** Decide whether Escape closes the whole dialog; returning false keeps it open (a step back inside it). */
  onEscape?: () => boolean;
  /** Decide whether a press on the open scrim closes the dialog; returning false keeps it open (a step back inside it). */
  onBackdrop?: () => boolean;
  onSubmit?: (event: SubmitEvent) => void;
  children?: JSX.Element;
  footer?: {
    cancel?: {
      label: string;
      onClick: () => void;
      disabled?: boolean;
    };
    confirm?: {
      label: string;
      onClick?: () => void;
      tone?: "primary" | "danger";
      disabled?: boolean;
    };
  };
}

export default function DialogShell(props: DialogShellProps) {
  const generatedTitleId = createUniqueId();
  const titleId = () => props.titleId ?? generatedTitleId;
  const formId = createUniqueId();
  const closeDisabled = () => props.closeDisabled ?? props.busy;
  const [expanded, setExpanded] = createSignal(false);
  let layer: HTMLDivElement | undefined;
  let panel: HTMLDivElement | undefined;
  // Captured during render, before focus moves into the dialog.
  const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  // Every open DialogShell is one layer of the shared modal stack; nested
  // dialogs keep the main stream covered until the last one unmounts.
  const releaseModalLayer = registerModalLayer();
  onCleanup(releaseModalLayer);

  // Expansions belong to one opening: a close request clears the local choice so
  // a caller that keeps the shell mounted reopens it collapsed.
  const close = () => {
    setExpanded(false);
    props.onClose();
  };

  createEffect(
    () => props.expandable,
    (expandable) => {
      if (!expandable) setExpanded(false);
    },
  );

  let mounted = false;
  let inertApplied = false;
  let covered: HTMLElement[] = [];

  function releaseCovered() {
    for (const element of covered) element.inert = false;
    covered = [];
    inertApplied = false;
  }

  function syncInert(enabled: boolean) {
    if (enabled === inertApplied) return;
    releaseCovered();
    if (!enabled) return;
    const host = layer?.parentElement;
    if (!layer || !host) return;
    for (const child of Array.from(host.children)) {
      if (child === layer) break;
      if (!(child instanceof HTMLElement) || child.inert) continue;
      // A shell-level return bar stays interactive over a modal Task card.
      if (child.hasAttribute("data-inert-exempt")) continue;
      child.inert = true;
      covered.push(child);
    }
    inertApplied = true;
  }

  // A modal takes the keyboard when it opens and gives it back to the control
  // that opened it when it closes. `onSettled` runs once the Portal has
  // inserted the layer into document.body, so `.focus()` and sibling `inert`
  // both act on connected elements.
  onSettled(() => {
    mounted = true;
    const focusInitial = () => {
      if (panel?.isConnected && !panel.contains(document.activeElement)) {
        (props.initialFocus?.() ?? firstFocusable(panel) ?? panel).focus({
          preventScroll: true,
        });
      }
    };
    focusInitial();
    queueMicrotask(focusInitial);
    syncInert(props.inertSiblings === true);
    return () => {
      mounted = false;
      releaseCovered();
      const target =
        typeof props.restoreFocus === "function"
          ? props.restoreFocus()
          : props.restoreFocus !== undefined
            ? props.restoreFocus
            : opener;
      if (target?.isConnected) target.focus();
    };
  });

  createEffect(
    () => props.inertSiblings === true,
    (enabled) => {
      if (mounted) syncInert(enabled);
    },
  );

  createEffect(
    () => [props.busy, props.escapeLayer] as const,
    ([busy, escapeLayer]) => {
      const releaseTrap = holdFocusIn({
        panel: () => panel,
        fallback: () => props.initialFocus?.() ?? firstFocusable(panel),
      });
      if (escapeLayer === false) {
        return () => releaseTrap();
      }
      let releaseLayer = () => {};
      const shortcutLayer = {
        id: "dialog",
        owner: () => layer ?? null,
        close: () => {
          if (busy) {
            // The shortcut layer pops before it asks, so a refusal has to put
            // the dialog back on top; otherwise the next Escape closes the
            // surface underneath.
            releaseLayer = openShortcutLayer(shortcutLayer);
            return;
          }
          if (props.onEscape?.() === false) {
            // The caller handled the press inside the dialog (a step back to
            // the previous view) and the same surface still owns Escape.
            releaseLayer = openShortcutLayer(shortcutLayer);
            return;
          }
          close();
        },
      };
      releaseLayer = openShortcutLayer(shortcutLayer);
      return () => {
        releaseTrap();
        releaseLayer();
      };
    },
  );

  const bodyClasses = () => ["dialog__body", props.bodyClass ?? ""].filter(Boolean).join(" ");

  return (
    <Portal>
      <div
        ref={layer}
        class={["dialog-layer", props.layerClass ?? ""].filter(Boolean).join(" ")}
        onPointerDown={(event) => {
          if (event.target !== event.currentTarget || props.busy) return;
          if (props.onBackdrop?.() === false) return;
          close();
        }}
      >
        {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the role is the caller's (dialog or alertdialog), and both support aria-modal, aria-labelledby and aria-describedby. */}
        <div
          {...dataAttrs(props)}
          ref={(element) => {
            panel = element;
            props.panelRef?.(element);
          }}
          class={[
            "dialog",
            `dialog--${props.size ?? "md"}`,
            props.expandable && expanded() ? "dialog--expanded" : "",
            props.class ?? "",
          ]
            .filter(Boolean)
            .join(" ")}
          role={props.role ?? "dialog"}
          tabindex={-1}
          aria-modal="true"
          aria-busy={props.busy === undefined ? undefined : props.busy ? "true" : "false"}
          aria-labelledby={props.labelledBy ?? (props.headerContent ? undefined : titleId())}
          aria-label={
            props.labelledBy !== undefined
              ? undefined
              : props.headerContent
                ? (props.ariaLabel ?? props.title)
                : props.ariaLabel
          }
          aria-describedby={props.describedBy}
          data-focus-owner={titleId()}
        >
          <header class="dialog__head">
            {props.headerStart}
            <Show
              when={props.headerContent}
              fallback={
                <h2 class="dialog__title" id={titleId()}>
                  {props.title}
                </h2>
              }
            >
              {(renderHeader) => <>{renderHeader()()}</>}
            </Show>
            {props.headerActions}
            <Show when={props.expandable}>
              <IconButton
                ref={(element) => props.expandRef?.(element)}
                icon={expanded() ? "collapse" : "expand"}
                label={
                  expanded()
                    ? (props.collapseLabel ?? t("common.collapseDialog"))
                    : (props.expandLabel ?? t("common.expandDialog"))
                }
                class="dialog__expand"
                shape="square"
                ariaExpanded={expanded()}
                onClick={() => setExpanded((value) => !value)}
              />
            </Show>
            <Show when={!props.hideClose}>
              <IconButton
                ref={(element) => props.closeRef?.(element)}
                icon="x"
                label={props.closeLabel}
                class="dialog__close"
                shape="square"
                disabled={closeDisabled()}
                onClick={() => {
                  if (!closeDisabled()) close();
                }}
              />
            </Show>
          </header>
          <Show when={!props.rawBody} fallback={props.children}>
            <Show
              when={props.onSubmit}
              fallback={<div class={bodyClasses()}>{props.children}</div>}
            >
              {(submit) => (
                <form class={bodyClasses()} id={formId} onSubmit={(event) => submit()(event)}>
                  {props.children}
                </form>
              )}
            </Show>
          </Show>
          {props.customFooter}
          <Show when={props.footer}>
            <footer class={["dialog__foot", props.footerClass ?? ""].filter(Boolean).join(" ")}>
              <Show when={props.footer?.cancel}>
                <Button
                  ref={(element) => props.cancelRef?.(element)}
                  variant="quiet"
                  disabled={props.footer?.cancel?.disabled ?? props.busy}
                  onClick={() => props.footer?.cancel?.onClick()}
                >
                  {props.footer?.cancel?.label}
                </Button>
              </Show>
              <Show when={props.footer?.confirm}>
                <Button
                  ref={(element) => props.confirmRef?.(element)}
                  variant={props.footer?.confirm?.tone === "danger" ? "danger" : "primary"}
                  type={props.onSubmit ? "submit" : "button"}
                  form={props.onSubmit ? formId : undefined}
                  disabled={props.footer?.confirm?.disabled ?? props.busy}
                  onClick={() => props.footer?.confirm?.onClick?.()}
                >
                  {props.footer?.confirm?.label}
                </Button>
              </Show>
            </footer>
          </Show>
        </div>
      </div>
    </Portal>
  );
}
