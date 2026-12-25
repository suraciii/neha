import type { JSX } from "@solidjs/web";
import { Errored, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import "./FaultBoundary.css";

// A failed surface must not take the shell with it: the roster and the rest of
// the client stay mounted while the main area offers Retry and Close. Retry
// clears the caught error, and Close returns to the neutral main area the page
// already shows, where the User can open another surface.
//
// When `onClose` is omitted (such as full-page routes or root entry safety
// nets), the Close action is omitted and the boundary offers Retry alone.
//
// When `modal` is true, the boundary covers a portaled overlay mounted outside
// `.app` (such as `TaskDialog`): its fallback renders inside `DialogShell` so
// it stays visible over the viewport, and Close asks the caller to dismiss the
// overlay without synchronously calling `reset()` (so an async mobile history
// close unmounts the boundary cleanly instead of remounting and re-throwing).
export default function FaultBoundary(props: {
  onClose?: () => void;
  modal?: boolean;
  children: JSX.Element;
}) {
  return (
    <Errored
      fallback={(_error, reset) =>
        props.modal ? (
          <DialogShell
            size="sm"
            role="alertdialog"
            ariaLabel={t("fault.text")}
            closeLabel={t("fault.close")}
            hideClose={!props.onClose}
            headerContent={() => <span class="dialog__title" aria-hidden="true" />}
            onClose={() => props.onClose?.()}
            footer={{
              ...(props.onClose
                ? { cancel: { label: t("fault.close"), onClick: () => props.onClose?.() } }
                : {}),
              confirm: { label: t("fault.retry"), tone: "primary", onClick: reset },
            }}
          >
            <p class="dialog__text">{t("fault.text")}</p>
          </DialogShell>
        ) : (
          <div class="fault-boundary" role="alert">
            <p class="fault-boundary__text">{t("fault.text")}</p>
            <div class="fault-boundary__actions">
              <Show when={props.onClose}>
                {(onClose) => (
                  <Button
                    variant="quiet"
                    onClick={() => {
                      // Clear the failed surface first: resetting the boundary rerenders
                      // its children, and a surface still selected would throw again.
                      onClose()();
                      reset();
                    }}
                  >
                    {t("fault.close")}
                  </Button>
                )}
              </Show>
              <Button variant="primary" onClick={reset}>
                {t("fault.retry")}
              </Button>
            </div>
          </div>
        )
      }
    >
      {props.children}
    </Errored>
  );
}
