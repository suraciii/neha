import type { JSX } from "@solidjs/web";
import { Portal } from "@solidjs/web";
import { createEffect, createUniqueId, Show } from "solid-js";

import { firstFocusable, holdFocusIn } from "@/shared/lib/focusTrap";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";

// The one modal shell: a compact (440px), medium (520px), or wide (1000x720,
// Settings only) dialog with a 56px head and a foot whose Cancel stays left of
// the primary or destructive action. Compact and medium size to their content.
export type DialogSize = "sm" | "md" | "lg";

export default function DialogShell(props: {
  title: string;
  closeLabel: string;
  size?: DialogSize;
  // A confirmation that interrupts the surface underneath may announce itself
  // as an alert dialog; every other surface keeps the dialog role.
  role?: "dialog" | "alertdialog";
  describedBy?: string;
  busy?: boolean;
  class?: string;
  footerClass?: string;
  onClose: () => void;
  onSubmit?: (event: SubmitEvent) => void;
  children?: JSX.Element;
  footer?: {
    cancel?: { label: string; onClick: () => void; disabled?: boolean };
    confirm?: {
      label: string;
      onClick?: () => void;
      tone?: "primary" | "danger";
      disabled?: boolean;
    };
  };
}) {
  const titleId = createUniqueId();
  const formId = createUniqueId();
  let panel: HTMLDivElement | undefined;
  // Captured during render, before focus moves into the dialog.
  const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;

  // A modal takes the keyboard when it opens and gives it back to the control
  // that opened it when it closes.
  createEffect(
    () => undefined,
    () => {
      queueMicrotask(() => {
        if (panel && !panel.contains(document.activeElement)) {
          (firstFocusable(panel) ?? panel).focus();
        }
      });
      return () => {
        if (opener?.isConnected) opener.focus();
      };
    },
  );

  createEffect(
    () => props.busy,
    (busy) => {
      const releaseTrap = holdFocusIn({
        panel: () => panel,
        fallback: () => firstFocusable(panel),
      });
      let releaseLayer = () => {};
      const layer = {
        id: "dialog",
        close: () => {
          if (busy) {
            // The shortcut layer pops before it asks, so a refusal has to put
            // the dialog back on top; otherwise the next Escape closes the
            // surface underneath.
            releaseLayer = openShortcutLayer(layer);
            return;
          }
          props.onClose();
        },
      };
      releaseLayer = openShortcutLayer(layer);
      return () => {
        releaseTrap();
        releaseLayer();
      };
    },
  );

  return (
    <Portal>
      <div
        class="dialog-layer"
        onPointerDown={(event) => {
          if (event.target === event.currentTarget && !props.busy) props.onClose();
        }}
      >
        {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the role is the caller's (dialog or alertdialog), and both support aria-modal, aria-labelledby and aria-describedby. */}
        <div
          ref={panel}
          class={["dialog", `dialog--${props.size ?? "md"}`, props.class ?? ""]
            .filter(Boolean)
            .join(" ")}
          role={props.role ?? "dialog"}
          aria-modal="true"
          aria-labelledby={titleId}
          aria-describedby={props.describedBy}
          data-focus-owner={titleId}
        >
          <header class="dialog__head">
            <h2 class="dialog__title" id={titleId}>
              {props.title}
            </h2>
            <IconButton
              icon="x"
              label={props.closeLabel}
              class="dialog__close"
              shape="square"
              disabled={props.busy}
              onClick={() => {
                if (!props.busy) props.onClose();
              }}
            />
          </header>
          <Show when={props.onSubmit} fallback={<div class="dialog__body">{props.children}</div>}>
            {(submit) => (
              <form class="dialog__body" id={formId} onSubmit={(event) => submit()(event)}>
                {props.children}
              </form>
            )}
          </Show>
          <Show when={props.footer}>
            <footer class={["dialog__foot", props.footerClass ?? ""].filter(Boolean).join(" ")}>
              <Show when={props.footer?.cancel}>
                <Button
                  variant="quiet"
                  disabled={props.footer?.cancel?.disabled}
                  onClick={() => props.footer?.cancel?.onClick()}
                >
                  {props.footer?.cancel?.label}
                </Button>
              </Show>
              <Show when={props.footer?.confirm}>
                <Button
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
