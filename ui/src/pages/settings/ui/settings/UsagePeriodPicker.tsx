import { For } from "solid-js";
import type { UsagePeriod } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import SettingsAction from "./SettingsAction";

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
    <SettingsAction>
      <label class="usage-period btn btn--quiet btn--sm">
        <Icon name="calendar" size="sm" />
        <span aria-hidden="true">{t(`settings.usage.period.${props.period}`)}</span>
        {calendarPeriod(props.period) && (
          <span class="usage-period__zone" aria-hidden="true">
            UTC
          </span>
        )}
        <Icon name="chevron-down" size="sm" />
        <select
          name="usage_period"
          aria-label={t("settings.usage.periodLabel")}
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
        </select>
      </label>
    </SettingsAction>
  );
}
