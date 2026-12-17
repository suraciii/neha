import { For } from "solid-js";
import type { UsagePeriod } from "@/shared/api";
import { t } from "@/shared/i18n";
import { Select } from "@/shared/ui/Field";

const periods: UsagePeriod[] = ["today", "days7", "month", "days30", "all"];

function calendarPeriod(period: UsagePeriod) {
  return period === "today" || period === "month";
}

export default function UsagePeriodPicker(props: {
  period: UsagePeriod;
  disabled: boolean;
  onPeriod: (period: UsagePeriod) => Promise<void>;
}) {
  return (
    <Select
      size="sm"
      class="usage-period"
      name="usage_period"
      ariaLabel={t("settings.usage.periodLabel")}
      disabled={props.disabled}
      value={props.period}
      onChange={(event) => void props.onPeriod(event.currentTarget.value as UsagePeriod)}
    >
      <For each={periods}>
        {(period) => (
          <option value={period}>
            {t(`settings.usage.period.${period}`)}
            {calendarPeriod(period) ? " (UTC)" : ""}
          </option>
        )}
      </For>
    </Select>
  );
}
