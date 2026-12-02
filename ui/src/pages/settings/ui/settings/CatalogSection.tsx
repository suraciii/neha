import { Show } from "solid-js";
import type { CatalogStatus } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { dayLabel } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import type { SectionProps } from "./SectionProps";

function stamp(seconds: number | null): string {
  if (seconds === null) return t("settings.catalog.never");
  return dayLabel(new Date(seconds * 1_000).toISOString(), locale());
}

export default function CatalogSection(
  props: SectionProps & {
    catalog: CatalogStatus | null;
    admin: boolean;
    busy: boolean;
    onCatalog: () => Promise<boolean>;
  },
) {
  async function refresh() {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onCatalog()) props.onNote("settings.catalog.updated");
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.catalog")}</h2>
        <Show when={props.catalog} fallback={<p class="rows__empty">{t("common.loading")}</p>}>
          {(catalog) => (
            <div class="detail-list">
              <div class="detail-row">
                <div class="detail-row__head">
                  <span class="detail-row__label">{t("settings.catalog.source")}</span>
                </div>
                <div class="detail-row__value mono">
                  {catalog().builtin ? t("settings.catalog.builtin") : catalog().source}
                </div>
              </div>
              <div class="detail-row">
                <div class="detail-row__head">
                  <span class="detail-row__label">{t("settings.catalog.fetchedAt")}</span>
                </div>
                <div class="detail-row__value">{stamp(catalog().fetched_at)}</div>
              </div>
              <div class="detail-row">
                <div class="detail-row__head">
                  <span class="detail-row__label">{t("settings.catalog.checkedAt")}</span>
                </div>
                <div class="detail-row__value">{stamp(catalog().checked_at)}</div>
              </div>
              <div class="detail-row">
                <div class="detail-row__head">
                  <span class="detail-row__label">{t("settings.catalog.vendorCount")}</span>
                </div>
                <div class="detail-row__value">{catalog().provider_count}</div>
              </div>
              <div class="detail-row">
                <div class="detail-row__head">
                  <span class="detail-row__label">{t("settings.catalog.modelCount")}</span>
                </div>
                <div class="detail-row__value">{catalog().model_count}</div>
              </div>
              <div class="detail-row">
                <div class="detail-row__head">
                  <span class="detail-row__label">{t("settings.catalog.freshness")}</span>
                </div>
                <div class="detail-row__value">
                  {catalog().stale ? t("settings.catalog.stale") : t("settings.catalog.fresh")}
                </div>
              </div>
            </div>
          )}
        </Show>
        <Show when={props.catalog?.builtin}>
          <p class="panel__note">{t("settings.catalog.kept")}</p>
        </Show>
        <Show when={props.admin}>
          <div class="bot-section__foot">
            <button
              class="btn btn--quiet"
              type="button"
              disabled={props.busy}
              onClick={() => void refresh()}
            >
              <Icon name="repeat" size="sm" />
              {props.busy ? t("settings.catalog.refreshing") : t("settings.catalog.refresh")}
            </button>
          </div>
        </Show>
      </section>
    </Show>
  );
}
