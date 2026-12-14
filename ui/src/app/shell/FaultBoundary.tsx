import type { JSX } from "@solidjs/web";
import { Errored } from "solid-js";
import { t } from "@/shared/i18n";

// A failed surface must not take the shell with it: the roster and the rest of
// the client stay mounted while the main area offers Retry and Close. Retry
// clears the caught error, and Close returns to the neutral main area the page
// already shows, where the User can open another surface.
export default function FaultBoundary(props: { onClose: () => void; children: JSX.Element }) {
  return (
    <Errored
      fallback={(_error, reset) => (
        <div class="select-chat" role="alert">
          <p class="select-chat__text">{t("fault.text")}</p>
          <div class="select-chat__actions">
            <button class="btn btn--primary" type="button" onClick={reset}>
              {t("fault.retry")}
            </button>
            <button
              class="btn btn--quiet"
              type="button"
              onClick={() => {
                // Clear the failed surface first: resetting the boundary rerenders
                // its children, and a surface still selected would throw again.
                props.onClose();
                reset();
              }}
            >
              {t("fault.close")}
            </button>
          </div>
        </div>
      )}
    >
      {props.children}
    </Errored>
  );
}
