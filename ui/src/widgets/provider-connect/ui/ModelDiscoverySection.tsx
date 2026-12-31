// The shared Model probe and discovery controls: the connection test and live
// fetch buttons, the structured probe answer, and the curated Model list both
// the catalog and custom endpoints use. The model owns every request and
// selection; this view renders what it exposes.
import { For, Show } from "solid-js";
import type { PreviewModel } from "@/shared/api";
import { t } from "@/shared/i18n";
import { deprecated, metadataUnavailable } from "@/shared/lib/domain";
import { providerTestMessage } from "@/shared/lib/models";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import Icon from "@/shared/ui/Icon";
import SearchInput from "@/shared/ui/SearchInput";
import { MODEL_SEARCH_THRESHOLD, type ProviderConnectModel } from "./createProviderConnectModel";

function tokenCount(tokens: number): string {
  return tokens.toLocaleString();
}

function thinkingText(model: PreviewModel): string {
  return (model.thinking?.levels ?? []).map((option) => t(`level.${option.level}`)).join(" · ");
}

function previewMeta(model: PreviewModel): string {
  return [
    t("settings.models.preview.contextOutput", {
      context: tokenCount(model.context_limit),
      output: tokenCount(model.max_output),
    }),
    model.reads_images ? t("bot.model.meta.images") : t("bot.model.meta.noImages"),
    model.tools ? t("bot.model.meta.tools") : t("bot.model.meta.noTools"),
    model.thinking
      ? t("settings.models.preview.thinking", { levels: thinkingText(model) })
      : t("settings.models.preview.noThinking"),
  ].join(" · ");
}

function PreviewMarks(props: { model: PreviewModel }) {
  return (
    <span class="model-marks">
      <Show when={deprecated(props.model)}>
        <Badge tone="warning">{t("model.deprecated")}</Badge>
      </Show>
      <Show when={metadataUnavailable(props.model)}>
        <Badge>{t("model.metadataUnavailable")}</Badge>
      </Show>
    </span>
  );
}

export default function ModelDiscoverySection(props: { model: ProviderConnectModel }) {
  const m = props.model;
  // A Settings directory connects every Model the endpoint lists, so it never
  // asks the reader to pick a starter subset: the disclosure becomes a
  // read-only list that still proves what arrived.
  const allEnabled = () => m.directoryMode();
  const showEntry = () =>
    m.mode() === "custom" ||
    (m.mode() === "catalog" &&
      m.known() !== undefined &&
      (m.props.onTestProvider !== undefined || m.props.onPreviewProvider !== undefined));
  const catalogFetchDisabled = () =>
    m.props.busy || m.discoveryLoading() || (m.mode() === "catalog" && m.apiKey().trim() === "");

  return (
    <>
      <Show when={showEntry()}>
        <div class="provider-model-entry">
          <Show when={m.props.onTestProvider}>
            <Button
              variant="quiet"
              size="sm"
              disabled={m.props.busy || m.testing()}
              onClick={() => void m.testConnection()}
            >
              {m.testing() ? t("settings.providers.testing") : t("settings.providers.test")}
            </Button>
          </Show>
          <Show when={m.props.onPreviewProvider}>
            <Button
              variant="quiet"
              size="sm"
              class="provider-model-entry__fetch"
              disabled={catalogFetchDisabled()}
              onClick={() => void m.runDiscovery({ automatic: false })}
            >
              {m.discoveryLoading()
                ? t(
                    m.mode() === "catalog"
                      ? "settings.models.preview.liveFetching"
                      : "settings.models.preview.fetching",
                  )
                : t("settings.models.preview.fetch")}
            </Button>
          </Show>
        </div>
      </Show>

      <Show when={m.testResult()}>
        {(result) => (
          <div
            class={
              result().ok ? "provider-test provider-test--ok" : "provider-test provider-test--warn"
            }
            role="status"
          >
            <p class="provider-test__line">{providerTestMessage(result())}</p>
            <Show when={result().suggested_base_url}>
              {(suggested) => (
                <Button
                  variant="link"
                  onClick={() => {
                    if (m.mode() === "catalog") {
                      m.setCatalogAdvanced(true);
                      m.setCatalogBaseUrl(suggested());
                      m.invalidateDiscovery();
                    } else {
                      m.setCustomBaseUrl(suggested());
                      m.invalidateDiscovery();
                    }
                  }}
                >
                  {t("settings.providers.test.useSuggested", { url: suggested() })}
                </Button>
              )}
            </Show>
          </div>
        )}
      </Show>

      <Show when={m.mode() !== "catalog" || m.known() !== undefined}>
        <Show when={m.discoveryLoading()}>
          <p class="caption" role="status">
            {t("settings.models.preview.liveFetching")}
          </p>
        </Show>
        <Show when={m.discoveryError()}>
          <p class="field__error" role="alert">
            {m.discoveryError()}
          </p>
          <Show when={m.mode() === "custom"}>
            <p class="caption">{t("settings.providers.retryHint")}</p>
          </Show>
        </Show>
        <Show when={m.discovery()}>
          {(preview) => (
            <section class="provider-preview" aria-label={t("settings.models.preview.curate")}>
              <div class="provider-preview__head">
                <p class="provider-preview__summary">
                  {preview().discovery_mode === "catalog"
                    ? t("settings.models.preview.catalogFallbackSummary", {
                        count: preview().models.length,
                        default: m.activeDefaultModel() ?? t("settings.models.default.none"),
                      })
                    : t("settings.models.preview.liveSummary", {
                        count: preview().models.length,
                        default: m.activeDefaultModel() ?? t("settings.models.default.none"),
                      })}
                </p>
                <Show when={preview().models.length > 0}>
                  <Show
                    when={!allEnabled()}
                    fallback={
                      <Button
                        variant="link"
                        ariaExpanded={m.curateOpen()}
                        onClick={() => m.setCurateOpen((open) => !open)}
                      >
                        <Icon name={m.curateOpen() ? "chevron-up" : "chevron-down"} size="sm" />
                        {t("settings.models.preview.expandAll", {
                          total: preview().models.length,
                        })}
                      </Button>
                    }
                  >
                    <Button
                      variant="link"
                      ariaExpanded={m.curateOpen()}
                      onClick={() => m.setCurateOpen((open) => !open)}
                    >
                      <Icon name={m.curateOpen() ? "chevron-up" : "chevron-down"} size="sm" />
                      {m.isCuratedSubset()
                        ? m.curateOpen()
                          ? t("settings.models.preview.curateActive", {
                              enabled: m.pickedNames().length,
                              total: preview().models.length,
                            })
                          : t("settings.models.preview.expandAll", {
                              total: preview().models.length,
                            })
                        : t("settings.models.preview.curate")}
                    </Button>
                  </Show>
                </Show>
              </div>
              {/* A directory connection enables the whole discovered list, so
                the summary says so where the reader looks, not only after
                opening the disclosure. */}
              <Show when={allEnabled() && preview().models.length > 0}>
                <p class="caption" role="status">
                  {t("settings.models.quick.allEnabled")}
                </p>
              </Show>
              <Show when={preview().suggested_base_url}>
                {(suggested) => (
                  <div class="provider-test provider-test--warn" role="status">
                    <p class="provider-test__line">{t("settings.providers.test.missingV1")}</p>
                    <Button
                      variant="link"
                      onClick={() => {
                        if (m.mode() === "catalog") {
                          m.setCatalogAdvanced(true);
                          m.setCatalogBaseUrl(suggested());
                        } else {
                          m.setCustomBaseUrl(suggested());
                        }
                        m.invalidateDiscovery();
                        void m.runDiscovery({ automatic: false });
                      }}
                    >
                      {t("settings.providers.test.useSuggested", { url: suggested() })}
                    </Button>
                  </div>
                )}
              </Show>
              <Show when={m.speechOnlySelection()}>
                <p class="caption" role="status">
                  {t("settings.models.preview.speechOnly")}
                </p>
              </Show>
              <Show when={m.missingToolModel()}>
                <p class="field__error" role="alert">
                  {t("settings.models.preview.atLeastOneTool")}
                </p>
              </Show>
              <Show when={m.curateOpen() && preview().models.length > 0}>
                <Show when={preview().models.length > MODEL_SEARCH_THRESHOLD}>
                  <SearchInput
                    size="sm"
                    name="discovery_search"
                    ariaLabel={t("settings.models.preview.search")}
                    placeholder={t("settings.models.preview.search")}
                    value={m.discoveryQuery()}
                    onInput={m.setDiscoveryQuery}
                  />
                </Show>
                <Show when={!allEnabled()}>
                  <div class="provider-preview__tools">
                    <span class="caption" role="status">
                      {t("settings.models.preview.selected", {
                        count: m.pickedNames().length,
                      })}
                    </span>
                    <Button
                      variant="link"
                      disabled={m.filteredDiscovery().length === 0 || m.allFilteredPicked()}
                      onClick={m.selectAllFiltered}
                    >
                      {t("settings.models.preview.selectAll")}
                    </Button>
                    <Button
                      variant="link"
                      disabled={m.onlyDefaultDisabled()}
                      onClick={m.keepOnlyDefaultModel}
                    >
                      {t("settings.models.preview.keepDefault")}
                    </Button>
                    <Button
                      variant="link"
                      disabled={m.picked().size === 0}
                      onClick={() => m.setPicked(new Set<string>())}
                    >
                      {t("settings.models.preview.clearAll")}
                    </Button>
                  </div>
                  <Show when={m.hiddenSelectedCount() > 0}>
                    <p class="caption" role="status">
                      {t("settings.models.preview.hiddenSelected", {
                        count: m.hiddenSelectedCount(),
                      })}
                    </p>
                  </Show>
                </Show>
                <Show
                  when={m.filteredDiscovery().length > 0}
                  fallback={
                    <Show when={m.discoveryQuery().trim() !== ""}>
                      <p class="caption" role="status">
                        {t("search.empty", { query: m.discoveryQuery().trim() })}
                      </p>
                    </Show>
                  }
                >
                  <div class="provider-preview__list">
                    <For each={m.filteredDiscovery()}>
                      {(entry) => (
                        <Show
                          when={!allEnabled()}
                          fallback={
                            <div class="provider-preview__row provider-preview__row--read">
                              <span class="provider-preview__name">
                                <span>{entry.display_name ?? entry.name}</span>
                                <Show
                                  when={entry.display_name && entry.display_name !== entry.name}
                                >
                                  <span class="provider-preview__id mono">{entry.name}</span>
                                </Show>
                                <Show when={m.activeDefaultModel() === entry.name}>
                                  <Badge>{t("settings.models.preview.defaultBadge")}</Badge>
                                </Show>
                                <PreviewMarks model={entry} />
                              </span>
                              <span class="provider-preview__meta">{previewMeta(entry)}</span>
                            </div>
                          }
                        >
                          <Checkbox
                            class="provider-preview__row provider-preview__row--pick"
                            name={`discover_${entry.name}`}
                            checked={m.picked().has(entry.name)}
                            onChange={(checked) => m.togglePicked(entry.name, checked)}
                          >
                            <span class="provider-preview__name">
                              <span>{entry.display_name ?? entry.name}</span>
                              <Show when={entry.display_name && entry.display_name !== entry.name}>
                                <span class="provider-preview__id mono">{entry.name}</span>
                              </Show>
                              <Show when={m.activeDefaultModel() === entry.name}>
                                <Badge>{t("settings.models.preview.defaultBadge")}</Badge>
                              </Show>
                              <PreviewMarks model={entry} />
                            </span>
                            <span class="provider-preview__meta">{previewMeta(entry)}</span>
                          </Checkbox>
                        </Show>
                      )}
                    </For>
                  </div>
                </Show>
              </Show>
            </section>
          )}
        </Show>
      </Show>
    </>
  );
}
