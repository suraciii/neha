import type { ComputerUsageRow, UsageSummaryResult } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { safeProviderName } from "@/shared/lib/models";
import {
  formatComputeDuration,
  formatCostCoverage,
  formatCredits,
  formatMicroUsd,
  modelProviderId,
  modelSourceLabels,
  usageEntityNames,
} from "@/shared/lib/usage";
import type { UsageLedgerFact, UsageLedgerRow } from "./UsageLedger";

type ModelRow = UsageSummaryResult["by_model"][number];

function scopeLabel(scope: ModelRow["provider_scope"]): string {
  return t(`settings.usage.scope.${scope}` as MessageKey);
}

/**
 * One presentation for a period's Model rows on both Usage surfaces. A Model
 * name alone is not a source. Show the safe captured name on identified rows,
 * disambiguating repeated labels without inventing ids for historical rows.
 */
export function modelUsageRows(rows: readonly ModelRow[]): UsageLedgerRow[] {
  const providers = modelSourceLabels(rows);
  return rows.map((row, index) => {
    const scope = scopeLabel(row.provider_scope);
    const providerId = modelProviderId(row);
    const provider = providers[index] ?? (providerId && safeProviderName(row.provider_name));
    const sub = provider && provider !== scope ? `${scope} · ${provider}` : scope;
    return {
      key: `model:${row.provider_scope}:${row.provider_id ?? row.model_name}:${index}`,
      name: row.model_name,
      model:
        providerId && row.model_name
          ? { scope: row.provider_scope, providerId, modelName: row.model_name }
          : undefined,
      sub,
      calls: row.calls,
      unpriced: row.unpriced_calls > 0,
      amount:
        row.provider_scope === "deployment"
          ? formatCredits(row.cost_micro_usd)
          : formatCostCoverage(row.cost_micro_usd, row.unpriced_calls, row.calls),
      facts:
        row.unpriced_calls > 0
          ? [
              {
                label: t("settings.usage.detail.unpriced"),
                value: row.unpriced_calls.toLocaleString(),
              },
            ]
          : [],
      usage: row.usage,
    };
  });
}

/**
 * The same Computer row on Personal Usage (the reader's own) and Space Usage
 * (an Admin's roster). A Local Deployment has no price, so runtime is the
 * amount; otherwise the amount is the recorded cost. The owner line remains on
 * a Space row, so two Computers that share a name stay distinct by both the
 * shared name discriminator and their owner.
 */
export function computerUsageRows(
  rows: readonly ComputerUsageRow[],
  options: {
    local: boolean;
    credits?: boolean;
    ownerOf?: (row: ComputerUsageRow) => string | null;
  },
): UsageLedgerRow[] {
  const displayNames = rows.map((row) =>
    row.deleted
      ? t("settings.usage.deletedComputer", { name: row.computer_name })
      : row.is_default
        ? t("computer.space")
        : row.computer_name,
  );
  const names = usageEntityNames(
    rows.map((row, index) => ({
      id: row.computer_id ?? null,
      name: displayNames[index] ?? row.computer_name,
    })),
  );
  return rows.map((row, index) => {
    const runtime = formatComputeDuration(row.seconds);
    const facts: UsageLedgerFact[] = [
      { label: t("settings.usage.col.sessions"), value: row.sessions.toLocaleString() },
    ];
    if (!options.local) {
      facts.unshift({ label: t("settings.usage.col.runtime"), value: runtime });
    }
    const owner = options.ownerOf?.(row) ?? null;
    return {
      key: `computer:${row.computer_id ?? row.computer_name}:${index}`,
      name: names[index] ?? displayNames[index] ?? row.computer_name,
      sub: owner ?? undefined,
      amount: options.local
        ? runtime
        : options.credits
          ? formatCredits(row.cost_micro_usd)
          : formatMicroUsd(row.cost_micro_usd),
      facts,
    };
  });
}
