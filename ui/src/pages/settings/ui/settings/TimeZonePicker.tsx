import { createMemo, createSignal } from "solid-js";

import { locale, t } from "@/shared/i18n";
import {
  listTimeZones,
  setTimeZonePreference,
  systemTimeZone,
  timeZoneOffsetLabel,
  timeZonePreference,
} from "@/shared/lib/timeZone";
import Combobox, { type ComboboxOption } from "@/shared/ui/Combobox";
import "./TimeZonePicker.css";

// The time-zone picker: the shared Combobox offers "Follow system" above every
// supported IANA zone, filtered by IANA id, localized name, or UTC offset. The
// zone list is built the first time the picker opens, so Settings never pays
// for hundreds of zones before a reader asks for them.
export default function TimeZonePicker() {
  const [opened, setOpened] = createSignal(false);

  const systemText = () => {
    const zone = systemTimeZone();
    const offset = timeZoneOffsetLabel(zone);
    return offset === null ? zone : `${zone} · ${offset}`;
  };
  const zoneOption = (id: string): ComboboxOption => {
    const offset = timeZoneOffsetLabel(id);
    return {
      value: id,
      label: offset === null ? id : `${id} · ${offset}`,
    };
  };

  const options = createMemo<ComboboxOption[]>(() => {
    const zone = systemText();
    const follow: ComboboxOption = {
      value: "system",
      label: t("settings.preferences.timeZone.followSystem", { zone }),
      keywords: [
        t("settings.preferences.timeZone.follow"),
        t("settings.preferences.timeZone.systemSearch"),
        zone,
        "system",
        "follow",
      ].join(" "),
    };
    if (!opened()) {
      const preference = timeZonePreference();
      return preference === "system" ? [follow] : [follow, zoneOption(preference)];
    }
    return [
      follow,
      ...listTimeZones(locale()).map((option) => ({
        value: option.id,
        label: `${option.id} · ${option.offsetLabel}`,
        description: option.localizedName === "" ? undefined : option.localizedName,
        keywords: option.searchText,
      })),
    ];
  });

  return (
    <Combobox
      class="time-zone-picker"
      label={t("settings.preferences.timeZone")}
      value={timeZonePreference()}
      onChange={(value) => setTimeZonePreference(value)}
      items={options()}
      searchPlaceholder={t("settings.preferences.timeZone.search")}
      emptyLabel={(query) => t("search.empty", { query: query.trim() })}
      align="end"
      minWidth={320}
      maxWidth={420}
      onOpenChange={(open) => {
        if (open) setOpened(true);
      }}
    />
  );
}
