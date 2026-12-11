import BootMark from "@/app/shell/BootMark";
import { t } from "@/shared/i18n";

// `local` is the last deployment mode this client learned. When it is a Local
// Space, the next move is on the computer the reader runs: wake it and start
// Neha. A Space whose mode was never read keeps the hosted words.
export default function Offline(props: { onRetry: () => void; local?: boolean }) {
  return (
    <div class="offline" role="alert">
      <BootMark />
      <h1 class="offline__title">
        {props.local ? t("boot.offline.local.title") : t("boot.offline.title")}
      </h1>
      <p class="offline__text">
        {props.local ? t("boot.offline.local.text") : t("boot.offline.text")}
      </p>
      <button class="btn btn--quiet" type="button" onClick={props.onRetry}>
        {t("boot.retry")}
      </button>
    </div>
  );
}
