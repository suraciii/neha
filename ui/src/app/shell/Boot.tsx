import { t } from "@/shared/i18n";

export default function Boot() {
  return (
    <div class="boot" role="status" aria-live="polite">
      <div class="boot__line">
        <span class="boot__mark">
          <svg viewBox="0 0 32 32" aria-hidden="true">
            <path d="M16 4.5 27 16 16 27.5 5 16Z" />
            <path d="M16 11.4 20.6 16 16 20.6 11.4 16Z" />
          </svg>
        </span>
        <span class="boot__label">{t("boot.opening")}</span>
        <span class="boot__spinner" aria-hidden="true" />
      </div>
      <p class="boot__detail">{t("boot.slow")}</p>
    </div>
  );
}
