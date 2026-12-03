import { createSignal, Show } from "solid-js";
import type { CatalogStatus } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { locale, t } from "@/shared/i18n";
import { dayLabel } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import type { SettingsReadStatus } from "../../model/store";

function stamp(seconds: number | null): string {
  if (seconds === null) return t("settings.catalog.never");
  return dayLabel(new Date(seconds * 1_000).toISOString(), locale());
}

export default function CatalogSection(props: {
  catalog: CatalogStatus | null;
  status: SettingsReadStatus;
  admin: boolean;
  busy: boolean;
  onCatalog: () => Promise<boolean>;
  onRefresh: () => Promise<void>;
  onNote: (note: MessageKey | null) => void;
}) {
  // The catalog supports the Model list, so its details stay folded until the
  // User asks for them. The summary keeps the current freshness in view.
  const [open, setOpen] = createSignal(false);

  async function refresh() {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onCatalog()) props.onNote("settings.catalog.updated");
  }

  return (
    <div class="provider-group">
      <div class="provider-line">
        <h3 class="provider-line__name">
          <button
            class="row-action"
            type="button"
            aria-expanded={open() ? "true" : "false"}
            aria-controls="model-catalog"
            onClick={() => setOpen(!open())}
          >
            <Icon name={open() ? "chevron-up" : "chevron-down"} size="sm" />
            {t("settings.catalog.title")}
          </button>
        </h3>
        <Show when={!open() && props.catalog}>
          <span class="provider-line__state">
            {props.catalog?.stale ? t("settings.catalog.stale") : t("settings.catalog.fresh")}
          </span>
        </Show>
      </div>
      <Show when={open()}>
        <div id="model-catalog" aria-busy={props.status === "loading" ? "true" : "false"}>
          <Show when={props.status === "error"}>
            <div class="panel__foot panel__foot--end">
              <p class="panel__note">{t("settings.read.error")}</p>
              <button
                class="btn btn--quiet"
                type="button"
                disabled={props.busy || props.status === "loading"}
                onClick={() => void props.onRefresh()}
              >
                {t("common.retry")}
              </button>
            </div>
          </Show>
          <Show
            when={props.catalog}
            fallback={
              <Show when={props.status === "idle" || props.status === "loading"}>
                <p class="rows__empty" role="status">
                  {t("common.loading")}
                </p>
              </Show>
            }
          >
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
                {props.busy ? t("common.working") : t("settings.catalog.refresh")}
              </button>
            </div>
          </Show>
        </div>
      </Show>
    </div>
  );
}
