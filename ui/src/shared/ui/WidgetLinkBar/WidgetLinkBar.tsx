import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import type { WidgetLinkPending } from "@/shared/lib/domain";
import { escapeControls } from "@/shared/lib/format";
import Button from "@/shared/ui/Button";
import "./WidgetLinkBar.css";

export interface WidgetLinkBarLabels {
  title: string;
  open: string;
  dismiss: string;
}

export interface WidgetLinkBarProps {
  pending: WidgetLinkPending | null;
  notice: string | null;
  entityLabel?: string | null;
  labels: WidgetLinkBarLabels;
  onConfirmEntity: () => void;
  onOpenExternal: () => void;
  onDismiss: () => void;
}

export default function WidgetLinkBar(props: WidgetLinkBarProps): JSX.Element {
  return (
    <>
      <Show when={props.pending}>
        {(pending) => {
          const externalUrl = () => {
            const current = pending();
            return current.kind === "external" ? current.url : null;
          };
          const display = () => {
            const current = pending();
            return current.kind === "external" ? current.url : (props.entityLabel ?? "");
          };
          return (
            <section class="widget-link-bar" aria-label={props.labels.title}>
              <div class="widget-link-bar__copy">
                <span class="widget-link-bar__label">{props.labels.title}</span>
                <Show when={display() !== ""}>
                  <p
                    class={`widget-link-bar__text${
                      pending().kind === "external" ? " widget-link-bar__mono" : ""
                    }`}
                  >
                    {escapeControls(display())}
                  </p>
                </Show>
              </div>
              <div class="widget-link-bar__actions">
                <Show
                  when={externalUrl()}
                  fallback={
                    <Button variant="primary" size="sm" onClick={props.onConfirmEntity}>
                      {props.labels.open}
                    </Button>
                  }
                >
                  {(url) => (
                    <Button
                      variant="primary"
                      size="sm"
                      href={url()}
                      target="_blank"
                      rel="noopener noreferrer"
                      onClick={props.onOpenExternal}
                    >
                      {props.labels.open}
                    </Button>
                  )}
                </Show>
                <Button variant="ghost" size="sm" onClick={props.onDismiss}>
                  {props.labels.dismiss}
                </Button>
              </div>
            </section>
          );
        }}
      </Show>
      <Show when={props.notice}>
        {(notice) => (
          <p class="widget-link-notice" role="status">
            {notice()}
          </p>
        )}
      </Show>
    </>
  );
}
