import { createMemo } from "solid-js";
import { t } from "@/shared/i18n";
import { VENDOR_ALIASES } from "@/shared/lib/domain";
import Combobox, { type ComboboxOption } from "@/shared/ui/Combobox";

export interface VendorOption {
  value: string;
  label: string;
  meta?: string;
}

// The catalog vendor picker: the shared Combobox keeps one searchable select
// for every long list, while this wrapper preserves the metadata column and
// the optional "none" choice existing callers expect.
export default function VendorPicker(props: {
  options: VendorOption[];
  value: string;
  name?: string;
  emptyLabel?: string;
  ariaLabel?: string;
  searchPlaceholder?: string;
  disabled?: boolean;
  onChange: (value: string) => void;
}) {
  const items = createMemo<ComboboxOption[]>(() => {
    const list: ComboboxOption[] = [];
    if (props.emptyLabel !== undefined) {
      list.push({ value: "", label: props.emptyLabel });
    }
    for (const option of props.options) {
      const keywords = [option.meta, ...(VENDOR_ALIASES[option.value] ?? [])]
        .filter((part): part is string => Boolean(part))
        .join(" ");
      list.push({
        value: option.value,
        label: option.label,
        description: option.meta,
        keywords,
      });
    }
    return list;
  });

  return (
    <Combobox
      class="vendor-picker"
      label={props.ariaLabel ?? t("settings.providers.vendor")}
      value={props.value}
      onChange={props.onChange}
      name={props.name}
      items={items()}
      placeholder={props.emptyLabel ?? ""}
      searchPlaceholder={props.searchPlaceholder ?? t("settings.models.quick.search")}
      emptyLabel={(query) => t("search.empty", { query: query.trim() })}
      disabled={props.disabled}
    />
  );
}
