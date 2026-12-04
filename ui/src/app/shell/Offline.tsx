import BootMark from "@/app/shell/BootMark";
import { t } from "@/shared/i18n";

export default function Offline(props: { onRetry: () => void }) {
  return (
    <div class="offline" role="alert">
      <BootMark />
      <h1 class="offline__title">{t("boot.offline.title")}</h1>
      <p class="offline__text">{t("boot.offline.text")}</p>
      <button class="btn btn--quiet" type="button" onClick={props.onRetry}>
        {t("boot.retry")}
      </button>
    </div>
  );
}
