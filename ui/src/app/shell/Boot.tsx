import BootMark from "@/app/shell/BootMark";
import { t } from "@/shared/i18n";

export default function Boot() {
  return (
    <div class="boot" role="status" aria-live="polite">
      <div class="boot__line">
        <BootMark />
        <span class="boot__label">{t("boot.opening")}</span>
        <span class="boot__spinner" aria-hidden="true" />
      </div>
      <p class="boot__detail">{t("boot.slow")}</p>
    </div>
  );
}
