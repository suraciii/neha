import type { JSX } from "@solidjs/web";
import { Errored } from "solid-js";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";

// A failed surface must not take the shell with it: the roster and the rest of
// the client stay mounted while the main area offers Retry and Close. Retry
// clears the caught error, and Close returns to the neutral main area the page
// already shows, where the User can open another surface.
//
// When `modal` is true, the boundary covers a portaled overlay mounted outside
// `.app` (such as `TaskDialog`): its fallback renders inside `DialogShell` so
// it stays visible over the viewport, and Close asks the caller to dismiss the
// overlay without synchronously calling `reset()` (so an async mobile history
// close unmounts the boundary cleanly instead of remounting and re-throwing).
export default function FaultBoundary(props: {
  onClose: () => void;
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
            headerContent={() => null}
            onClose={() => props.onClose()}
            footer={{
              cancel: { label: t("fault.close"), onClick: () => props.onClose() },
              confirm: { label: t("fault.retry"), tone: "primary", onClick: reset },
            }}
          >
            <p role="alert">{t("fault.text")}</p>
          </DialogShell>
        ) : (
          <div class="select-chat" role="alert">
            <p class="select-chat__text">{t("fault.text")}</p>
            <div class="select-chat__actions">
              <Button
                variant="quiet"
                onClick={() => {
                  // Clear the failed surface first: resetting the boundary rerenders
                  // its children, and a surface still selected would throw again.
                  props.onClose();
                  reset();
                }}
              >
                {t("fault.close")}
              </Button>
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
