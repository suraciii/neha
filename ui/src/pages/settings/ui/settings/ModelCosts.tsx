import { createMemo, Show } from "solid-js";
import type { UsagePeriod, UsageSummaryResult } from "@/shared/api";
import { t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import {
  formatCostCoverage,
  formatCredits,
  formatMicroUsd,
  formatMixedCost,
  scopeCoverage,
} from "@/shared/lib/usage";
import Banner from "@/shared/ui/Banner";
import EmptyState from "@/shared/ui/EmptyState";
import Meter from "@/shared/ui/Meter";
import { LoadingState } from "@/shared/ui/Spinner";
import type { SettingsReadStatus } from "../../model/store";
import UsageBill from "./UsageBill";
import UsageLedger from "./UsageLedger";
import type { UsageModelPrice } from "./usagePrice";
import { modelUsageRows } from "./usageRows";
import "./ModelCosts.css";

// The Models shortcut is a receipt, not the full Usage report. Its amount
// never includes Hosted Compute, even when the underlying read contains both.
export default function ModelCosts(props: {
  scope: "me" | "space";
  period: UsagePeriod;
  status: SettingsReadStatus;
  summary: UsageSummaryResult | null;
  modelPrice?: UsageModelPrice;
  onRetry: () => Promise<void>;
}) {
  const current = createMemo(() => {
    const bill = props.summary;
    return bill?.scope === props.scope && bill.period === props.period ? bill : null;
  });
  const rows = createMemo(() => modelUsageRows(current()?.by_model ?? []));
  const limit = () => (props.scope === "me" ? current()?.my_quota : null);
  return (
    <section class="model-costs" aria-busy={props.status === "loading" ? "true" : undefined}>
      <Show when={props.status === "error"}>
        <Banner tone="error" retryLabel={t("common.retry")} onRetry={() => void props.onRetry()}>
          {t("settings.read.error")}
        </Banner>
      </Show>
      <Show when={!current() && props.status === "loading"}>
        <LoadingState label={t("common.loading")} />
      </Show>
      <Show when={current()}>
        {(bill) => (
          <>
            <Show
              when={bill().call_count > 0 || rows().length > 0 || bill().model_cost_micro_usd > 0}
              fallback={
                <EmptyState title={t("settings.usage.models.empty")} size="sm" align="start" />
              }
            >
              <UsageBill
                compact
                label={
                  props.scope === "me"
                    ? t("settings.usage.models.mine")
                    : t("settings.usage.models.space")
                }
                amount={(() => {
                  const summary = bill();
                  const space = scopeCoverage(summary, "space");
                  const personal = scopeCoverage(summary, "personal");
                  const byokCalls = space.calls + personal.calls;
                  const byokUnpriced = space.unpriced + personal.unpriced;
                  const byokCost =
                    summary.space_owned_cost_micro_usd + summary.personal_cost_micro_usd;
                  const deploymentOnly =
                    summary.by_model.length > 0 &&
                    byokCost === 0 &&
                    byokCalls === 0 &&
                    summary.by_model.every((row) => row.provider_scope === "deployment");
                  if (summary.deployment_cost_micro_usd > 0) {
                    return formatMixedCost(
                      summary.deployment_cost_micro_usd,
                      byokCost,
                      byokUnpriced,
                      byokCalls,
                      byokCost === 0 && byokCalls === 0,
                    );
                  }
                  if (deploymentOnly && summary.model_cost_micro_usd === 0) {
                    return formatCredits(0);
                  }
                  return formatCostCoverage(
                    summary.model_cost_micro_usd,
                    summary.unpriced_calls,
                    summary.call_count,
                  );
                })()}
                calls={bill().call_count}
                usage={bill().usage}
                facts={[]}
                sources={[]}
                note={
                  bill().unpriced_calls
                    ? t("settings.usage.models.unpriced", {
                        count: bill().unpriced_calls.toLocaleString(),
                      })
                    : undefined
                }
                onLocateUnpriced={rows().some((row) => row.unpriced) ? "current" : undefined}
              />
            </Show>
            <Show when={limit()}>
              {(quota) => (
                <Show when={quota().limit_micro_usd != null}>
                  <div class="usage-quota">
                    <div class="usage-quota__head">
                      <span class="usage-quota__label">{t("settings.usage.quota.limitLabel")}</span>
                      <span>
                        {t("settings.usage.models.remaining", {
                          amount: formatMicroUsd(
                            Math.max(0, (quota().limit_micro_usd ?? 0) - quota().spent_micro_usd),
                          ),
                        })}
                      </span>
                    </div>
                    <Meter
                      value={quota().spent_micro_usd}
                      max={quota().limit_micro_usd ?? 0}
                      zeroMax="full"
                      tone={quota().exhausted ? "danger" : "accent"}
                      label={t("settings.usage.quota.limitLabel")}
                    />
                    <div class="usage-quota__meta">
                      {t("settings.usage.quota.progress", {
                        spent: formatMicroUsd(quota().spent_micro_usd),
                        limit: formatMicroUsd(quota().limit_micro_usd ?? 0),
                        resets: dateTimeLabel(quota().resets_at),
                      })}
                    </div>
                  </div>
                </Show>
              )}
            </Show>
            <Show when={rows().length}>
              <div class="usage-breakdown">
                <h3 class="usage-breakdown__title">{t("settings.usage.byModel.title")}</h3>
                <UsageLedger
                  rows={rows()}
                  label={t("settings.usage.byModel.title")}
                  modelPrice={props.modelPrice}
                />
              </div>
              <p class="panel__note">{t("settings.usage.estimateNote")}</p>
            </Show>
          </>
        )}
      </Show>
    </section>
  );
}
