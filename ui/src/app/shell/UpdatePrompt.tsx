// The Space serves another client build, but this page can still talk to it.
// The prompt offers the one reload; it never reloads on its own and remembers
// a dismissal for that build only.
import { createSignal, onCleanup, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { reloadToCurrentShell } from "@/shared/lib/pwa";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";

export default function UpdatePrompt(props: { onDismiss: () => void }) {
  const [busy, setBusy] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  let panel: HTMLDivElement | undefined;
  let later: HTMLButtonElement | undefined;
  let previous: HTMLElement | null = null;

  function close() {
    if (!busy()) props.onDismiss();
  }

  onSettled(() => {
    // The prompt opens without a gesture, so the keep choice takes the focus:
    // a pending Enter must not reload the page.
    previous = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    later?.focus();
    const remove = openShortcutLayer({ id: "space-update", close });
    return () => {
      remove();
      if (previous?.isConnected) previous.focus();
    };
  });
  onCleanup(holdFocusIn({ panel: () => panel, fallback: () => later }));

  async function reload() {
    if (busy()) return;
    setBusy(true);
    setFailed(false);
    if (!(await reloadToCurrentShell())) {
      setBusy(false);
      setFailed(true);
    }
  }

  return (
    <div class="dialog-layer">
      <div
        class="dialog confirm-dialog space-update"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-labelledby="space-update-title"
        aria-describedby="space-update-text"
      >
        <header class="dialog__head">
          <h2 class="dialog__title" id="space-update-title">
            {t("update.title")}
          </h2>
          <button
            class="dialog__close"
            type="button"
            aria-label={t("update.later")}
            disabled={busy()}
            onClick={close}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <div class="confirm-dialog__body">
          <p class="confirm-dialog__text" id="space-update-text">
            {t("update.text")}
          </p>
          <p class="confirm-dialog__text">{t("update.note")}</p>
          <Show when={failed()}>
            <p class="roster__form-error" role="alert">
              {t("update.failed")}
            </p>
          </Show>
          <div class="confirm-dialog__actions">
            <button
              class="btn btn--quiet"
              type="button"
              ref={later}
              disabled={busy()}
              onClick={close}
            >
              {t("update.later")}
            </button>
            <button
              class="btn btn--primary"
              type="button"
              disabled={busy()}
              onClick={() => void reload()}
            >
              {busy() ? t("update.reloading") : t("update.reload")}
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
