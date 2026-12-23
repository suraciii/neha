import { For } from "solid-js";
import { type Locale, locale, SUPPORTED_LOCALES, setLocale, t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import "./LocaleSwitch.css";

// A scalable language dropdown for standalone entry headers: the native select
// fills the entire pill so clicking the globe, text, caret, or padding opens
// the menu across desktop and mobile without relying on a 2-locale toggle.
export default function LocaleSwitch(props: { class?: string; iconOnly?: boolean }) {
  return (
    <span
      class={`locale-switch${props.iconOnly ? " locale-switch--icon" : ""} ${props.class ?? ""}`}
    >
      <Icon name="globe" size="sm" class="locale-switch__globe" />
      <select
        class="locale-switch__select"
        aria-label={t("locale.label")}
        value={locale()}
        onChange={(event) => setLocale(event.currentTarget.value as Locale)}
      >
        <For each={SUPPORTED_LOCALES}>
          {(item) => (
            <option value={item.value} lang={item.value}>
              {item.nativeLabel}
            </option>
          )}
        </For>
      </select>
      <Icon name="chevron-down" size="sm" class="locale-switch__caret" />
    </span>
  );
}
