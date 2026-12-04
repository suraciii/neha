// The startup lists did not read. The Space is not known to be empty, so this
// is a read failure with a retry, never first-run setup.
import { createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { reloadToCurrentShell } from "@/shared/lib/pwa";

export default function WorkspaceFailure(props: { busy: boolean; onRetry: () => void }) {
  const [failed, setFailed] = createSignal(false);

  async function reload() {
    setFailed(false);
    if (!(await reloadToCurrentShell())) setFailed(true);
  }

  return (
    <div class="select-chat" role="alert">
      <h2>{t("workspace.failed.title")}</h2>
      <p class="select-chat__text">{t("workspace.failed.text")}</p>
      <Show when={failed()}>
        <p class="select-chat__text" role="alert">
          {t("workspace.reloadFailed")}
        </p>
      </Show>
      <div class="select-chat__actions">
        <button
          class="btn btn--primary"
          type="button"
          disabled={props.busy}
          onClick={props.onRetry}
        >
          {t("boot.retry")}
        </button>
        <button class="btn btn--quiet" type="button" onClick={() => void reload()}>
          {t("workspace.reload")}
        </button>
      </div>
    </div>
  );
}
