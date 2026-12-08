import { createSignal, Show } from "solid-js";
import type { CatalogStatus } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { locale, t } from "@/shared/i18n";
import { dayLabel } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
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

// Where the in-use catalog came from. A built-in snapshot answers its own word;
// otherwise the cache's source URL stands as the record states it.
function sourceLabel(catalog: CatalogStatus): string {
  if (catalog.builtin === true) return t("settings.catalog.builtin");
  return typeof catalog.source === "string" && catalog.source !== "" ? catalog.source : NOT_STATED;
}

// How many Providers or Models the in-use catalog names.
function countLabel(value: number): string {
  return typeof value === "number" && Number.isFinite(value) ? String(value) : NOT_STATED;
}

// Whether a newer catalog is due, when the record states it.
function freshnessLabel(stale: boolean | undefined): string | null {
  if (typeof stale !== "boolean") return null;
  return stale ? t("settings.catalog.stale") : t("settings.catalog.fresh");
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
          {(catalog) => (
            <Show when={freshnessLabel(catalog().stale)}>
              {(state) => <span class="provider-line__state">{state()}</span>}
            </Show>
          )}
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
                  <div class="detail-row__value mono">{sourceLabel(catalog())}</div>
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
