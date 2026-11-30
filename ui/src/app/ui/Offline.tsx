import { t } from "@/shared/i18n";

export default function Offline(props: { onRetry: () => void }) {
  return (
    <div class="offline" role="alert">
      <span class="boot__mark">
        <svg viewBox="0 0 32 32" aria-hidden="true">
          <path d="M16 4.5 27 16 16 27.5 5 16Z" />
          <path d="M16 11.4 20.6 16 16 20.6 11.4 16Z" />
        </svg>
      </span>
      <h1 class="offline__title">{t("boot.offline.title")}</h1>
      <p class="offline__text">{t("boot.offline.text")}</p>
      <button class="btn btn--quiet" type="button" onClick={props.onRetry}>
        {t("boot.retry")}
      </button>
    </div>
  );
}
