// The Space serves another client build than the page speaks. Only loading
// that build can continue, so this replaces the shell instead of floating over
// it; the page itself has nothing else to offer.
import { createSignal, Show } from "solid-js";
import BootMark from "@/app/shell/BootMark";
import { t } from "@/shared/i18n";
import { reloadToCurrentShell } from "@/shared/lib/pwa";

export default function PageExpired() {
  const [busy, setBusy] = createSignal(false);
  const [failed, setFailed] = createSignal(false);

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
    <div class="offline" role="alert">
      <BootMark />
      <h1 class="offline__title">{t("outdated.title")}</h1>
      <p class="offline__text">{t("outdated.text")}</p>
      <Show when={failed()}>
        <p class="offline__text" role="alert">
          {t("outdated.failed")}
        </p>
      </Show>
      <button
        class="btn btn--primary"
        type="button"
        disabled={busy()}
        onClick={() => void reload()}
      >
        {busy() ? t("outdated.reloading") : t("outdated.reload")}
      </button>
      <p class="offline__text">{t("outdated.note")}</p>
    </div>
  );
}
