import { createSignal, Show } from "solid-js";
import type { CatalogStatus } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { locale, t } from "@/shared/i18n";
import { dayLabel } from "@/shared/lib/format";
import Banner from "@/shared/ui/Banner";
import Disclosure from "@/shared/ui/Disclosure";
import IconButton from "@/shared/ui/IconButton";
import type { SettingsReadStatus } from "../../model/store";

// A value the record does not state. A missing field is not a stated value:
// the row leaves it unread rather than claiming "never" or a count of zero.
const NOT_STATED = "—";

// A timestamp the record states, in unix seconds. An absent field is not a
// recorded null, so only an explicit null reads as "never".
function stamp(seconds: number | null | undefined): string {
  if (seconds === null) return t("settings.catalog.never");
  if (typeof seconds !== "number" || !Number.isFinite(seconds)) return NOT_STATED;
  return dayLabel(new Date(seconds * 1_000).toISOString(), locale());
}

function countLabel(value: number | undefined): string {
  return typeof value === "number" && Number.isFinite(value) ? String(value) : NOT_STATED;
}

// How many Providers or Models the in-use catalog names.
function sourceLabel(catalog: CatalogStatus): string {
  if (catalog.builtin === true) return t("settings.catalog.builtin");
  return typeof catalog.source === "string" && catalog.source !== "" ? catalog.source : NOT_STATED;
}

function freshnessLabel(stale: boolean | undefined): string | null {
  if (typeof stale !== "boolean") return null;
  return stale ? t("settings.catalog.stale") : t("settings.catalog.fresh");
}

// The catalog supports the Model list, so its details stay folded behind one
// quiet line at the foot of the section. The line already states freshness and
// size and is readable by every Member; opening it reveals where the snapshot
// came from. Refresh stays beside the line for the roles that may run it.
export default function CatalogSection(props: {
  catalog: CatalogStatus | null;
  status: SettingsReadStatus;
  admin: boolean;
  busy: boolean;
  onCatalog: () => Promise<boolean>;
  onRefresh: () => Promise<void>;
  onNote: (note: MessageKey | null) => void;
}) {
  const [open, setOpen] = createSignal(false);
  const [refreshing, setRefreshing] = createSignal(false);

  const summary = () => {
    const catalog = props.catalog;
    if (!catalog) {
      return props.status === "error" ? t("settings.read.error") : t("common.loading");
    }
    const state = freshnessLabel(catalog.stale) ?? NOT_STATED;
    const fetched = stamp(catalog.fetched_at);
    const withDate =
      fetched === NOT_STATED || fetched === t("settings.catalog.never")
        ? state
        : `${state} · ${fetched}`;
    return t("settings.models.catalog.summary", {
      state: withDate,
      count: countLabel(catalog.provider_count),
    });
  };

  async function refresh() {
    if (props.busy || refreshing()) return;
    props.onNote(null);
    setRefreshing(true);
    try {
      if (await props.onCatalog()) props.onNote("settings.catalog.updated");
    } finally {
      setRefreshing(false);
    }
  }

  return (
    <div class="model-catalog">
      <div class="model-catalog__line">
        <Disclosure
          class="model-catalog__fold"
          summaryClass="model-catalog__toggle"
          controls="model-catalog"
          open={open()}
          onToggle={(next) => setOpen(next)}
          summary={
            <span class="model-catalog__label">
              <span class="model-catalog__title">{t("settings.catalog.title")}</span>
              <span class="model-catalog__summary">{summary()}</span>
            </span>
          }
        />
        <Show when={props.admin}>
          <IconButton
            icon="repeat"
            size="sm"
            label={t("settings.catalog.refresh")}
            disabled={props.busy}
            loading={refreshing()}
            onClick={() => void refresh()}
          />
        </Show>
      </div>
      <Show when={open()}>
        <div id="model-catalog" aria-busy={props.status === "loading" ? "true" : "false"}>
          <Show when={props.status === "error"}>
            <Banner
              tone="error"
              retryLabel={t("common.retry")}
              retryDisabled={props.busy || props.status === "loading"}
              onRetry={() => void props.onRefresh()}
            >
              {t("settings.read.error")}
            </Banner>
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
                  <div class={`detail-row__value${catalog().builtin ? "" : " mono"}`}>
                    {sourceLabel(catalog())}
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
                  <div class="detail-row__value">{countLabel(catalog().provider_count)}</div>
                </div>
                <div class="detail-row">
                  <div class="detail-row__head">
                    <span class="detail-row__label">{t("settings.catalog.modelCount")}</span>
                  </div>
                  <div class="detail-row__value">{countLabel(catalog().model_count)}</div>
                </div>
                <div class="detail-row">
                  <div class="detail-row__head">
                    <span class="detail-row__label">{t("settings.catalog.freshness")}</span>
                  </div>
                  <div class="detail-row__value">
                    {freshnessLabel(catalog().stale) ?? NOT_STATED}
                  </div>
                </div>
              </div>
            )}
          </Show>
          <Show when={props.catalog?.builtin}>
            <p class="panel__note">{t("settings.catalog.kept")}</p>
          </Show>
        </div>
      </Show>
    </div>
  );
}
