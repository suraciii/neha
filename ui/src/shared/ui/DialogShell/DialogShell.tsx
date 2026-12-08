import type { JSX } from "@solidjs/web";
import { Portal } from "@solidjs/web";
import { createEffect, createUniqueId, Show } from "solid-js";

import { holdFocusIn } from "@/shared/lib/focusTrap";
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
  busy?: boolean;
  class?: string;
  onClose: () => void;
  children?: JSX.Element;
  footer?: {
    cancel?: { label: string; onClick: () => void };
    confirm?: {
      label: string;
      onClick: () => void;
      tone?: "primary" | "danger";
      disabled?: boolean;
    };
  };
}) {
  const titleId = createUniqueId();
  let panel: HTMLDivElement | undefined;

  createEffect(
    () => props.busy,
    (busy) => {
      const releaseTrap = holdFocusIn({ panel: () => panel, fallback: () => undefined });
      const releaseLayer = openShortcutLayer({
        id: "dialog",
        close: () => {
          if (!busy) props.onClose();
        },
      });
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
        <div
          ref={panel}
          class={["dialog", `dialog--${props.size ?? "md"}`, props.class ?? ""]
            .filter(Boolean)
            .join(" ")}
          role="dialog"
          aria-modal="true"
          aria-labelledby={titleId}
        >
          <header class="dialog__head">
            <h2 class="dialog__title" id={titleId}>
              {props.title}
            </h2>
            <IconButton
              icon="x"
              label={props.closeLabel}
              shape="circle"
              onClick={() => {
                if (!props.busy) props.onClose();
              }}
            />
          </header>
          <div class="dialog__body">{props.children}</div>
          <Show when={props.footer}>
            <footer class="dialog__foot">
              <Show when={props.footer?.cancel}>
                <Button variant="quiet" onClick={() => props.footer?.cancel?.onClick()}>
                  {props.footer?.cancel?.label}
                </Button>
              </Show>
              <Show when={props.footer?.confirm}>
                <Button
                  variant={props.footer?.confirm?.tone === "danger" ? "danger" : "primary"}
                  disabled={props.footer?.confirm?.disabled ?? props.busy}
                  onClick={() => props.footer?.confirm?.onClick()}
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
