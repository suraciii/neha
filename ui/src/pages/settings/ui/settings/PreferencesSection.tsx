import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import type { InFlightMode, LabFlagView } from "@/shared/api";
import {
  type Locale,
  type LocalePreference,
  localePreference,
  type MessageKey,
  SUPPORTED_LOCALES,
  setLocalePreference,
  systemLocale,
  t,
} from "@/shared/i18n";
import type { LabCopyEntry } from "@/shared/lib/flags";
import { setTheme, type ThemePreference, themePreference } from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import DetailRow from "@/shared/ui/DetailRow";
import { Select } from "@/shared/ui/Field";
import Icon, { type IconName } from "@/shared/ui/Icon";
import Radio from "@/shared/ui/Radio";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import LabsGroup, { type LabsFlagsStatus } from "./LabsGroup";
import TimeZonePicker from "./TimeZonePicker";
import "./SettingsGroup.css";

const SENDING_CHOICES: Record<
  InFlightMode,
  { label: MessageKey; hint: MessageKey; icon: IconName }
> = {
  steer: {
    label: "settings.sending.steer",
    hint: "settings.sending.steer.hint",
    icon: "message",
  },
  queue: {
    label: "settings.sending.queue",
    hint: "settings.sending.queue.hint",
    icon: "clock",
  },
};
const SENDING_ORDER: InFlightMode[] = ["steer", "queue"];

const THEME_CHOICES: {
  value: ThemePreference;
  label: MessageKey;
  icon: IconName;
}[] = [
  { value: "system", label: "settings.appearance.system", icon: "monitor" },
  { value: "light", label: "settings.appearance.light", icon: "sun" },
  { value: "dark", label: "settings.appearance.dark", icon: "moon" },
];

// The language name in its own script, so a reader recognizes a system
// language the interface does not currently show.
function nativeLabel(value: Locale): string {
  return SUPPORTED_LOCALES.find((item) => item.value === value)?.nativeLabel ?? value;
}

// A choice with consequences stays collapsed to its confirmed value. The
// summary is a real button so the whole row opens with a pointer or a keyboard,
// and the options themselves are removed from the page until asked for.
function Fold(props: {
  label: string;
  note?: string;
  value: string;
  open: boolean;
  onToggle: () => void;
  children: JSX.Element;
}) {
  const id = createUniqueId();
  return (
    <div class={`settings-fold${props.open ? " settings-fold--open" : ""}`}>
      <button
        class="settings-fold__summary"
        type="button"
        aria-expanded={props.open ? "true" : "false"}
        aria-controls={id}
        onClick={props.onToggle}
      >
        <span class="settings-fold__text">
          <span class="settings-fold__label">{props.label}</span>
          <Show when={props.note}>
            {(note) => <span class="settings-fold__note">{note()}</span>}
          </Show>
        </span>
        <span class="settings-fold__value">
          <span>{props.value}</span>
          <Icon name="chevron-down" size="sm" />
        </span>
      </button>
      <Show when={props.open}>
        <div class="settings-fold__body" id={id}>
          {props.children}
        </div>
      </Show>
    </div>
  );
}

export default function PreferencesSection(props: {
  shown: boolean;
  inFlightMode: InFlightMode;
  busy: boolean;
  onInFlightMode: (mode: InFlightMode) => Promise<boolean>;
  onNote: (key: MessageKey | null) => void;
  soloLocal?: boolean;
  memberCount?: number;
  labs?: readonly LabFlagView[];
  flagsStatus?: LabsFlagsStatus;
  labCopy?: Readonly<Record<string, LabCopyEntry>>;
  onSetLab?: (key: string, enabled: boolean | null) => Promise<boolean>;
  onRetryFlags?: () => Promise<void>;
}) {
  const [error, setError] = createSignal<MessageKey | null>(null);
  const [sendingOpen, setSendingOpen] = createSignal(false);
  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown) setSendingOpen(false);
    },
  );

  // The desktop shell keeps language and time zone in its own file, away from
  // any Space origin, so the page states that scope only when it is running in
  // the app.
  const desktop = () =>
    typeof window !== "undefined" && typeof window.nehaDesktop?.getPreferences === "function";

  const sendingChoice = () => SENDING_CHOICES[props.inFlightMode];

  async function chooseInFlightMode(mode: InFlightMode) {
    const saved = await props.onInFlightMode(mode);
    setError(saved ? null : "settings.sending.error");
  }

  function appearanceRow() {
    return (
      <DetailRow label={t("settings.appearance.choices")} class="detail-row--inline">
        <SegmentedControl<ThemePreference>
          label={t("settings.appearance.choices")}
          value={themePreference()}
          items={THEME_CHOICES.map((choice) => ({
            value: choice.value,
            label: t(choice.label),
            icon: choice.icon,
          }))}
          onChange={setTheme}
        />
      </DetailRow>
    );
  }

  function languageRow() {
    return (
      <DetailRow label={t("settings.preferences.language")} class="detail-row--inline">
        <Select
          inline
          size="sm"
          name="language"
          ariaLabel={t("settings.preferences.language")}
          value={localePreference()}
          onChange={(event) => setLocalePreference(event.currentTarget.value as LocalePreference)}
        >
          <option value="system">
            {t("settings.preferences.language.system", {
              language: nativeLabel(systemLocale()),
            })}
          </option>
          <For each={SUPPORTED_LOCALES}>
            {(item) => (
              <option value={item.value} lang={item.value}>
                {item.nativeLabel}
              </option>
            )}
          </For>
        </Select>
      </DetailRow>
    );
  }

  function timeZoneRow() {
    return (
      <DetailRow label={t("settings.preferences.timeZone")} class="detail-row--inline">
        <TimeZonePicker />
      </DetailRow>
    );
  }

  function syncedGroup() {
    return (
      <div class="settings-group">
        <h3 class="settings-group__title">{t("settings.preferences.synced")}</h3>

        <Fold
          label={t("settings.sending.choices")}
          value={t(sendingChoice().label)}
          open={sendingOpen()}
          onToggle={() => setSendingOpen(!sendingOpen())}
        >
          <div class="rows" role="radiogroup" aria-label={t("settings.sending.choices")}>
            <For each={SENDING_ORDER}>
              {(mode) => (
                <Radio
                  class="row settings-choice"
                  name="in_flight_mode"
                  value={mode}
                  checked={props.inFlightMode === mode}
                  disabled={props.busy}
                  onChange={() => void chooseInFlightMode(mode)}
                >
                  <span class="settings-choice__icon">
                    <Icon name={SENDING_CHOICES[mode].icon} size="sm" />
                  </span>
                  <span class="row__text">
                    <span class="row__name">{t(SENDING_CHOICES[mode].label)}</span>
                    <span class="row__meta">{t(SENDING_CHOICES[mode].hint)}</span>
                  </span>
                </Radio>
              )}
            </For>
          </div>
          <Show when={error()}>{(key) => <Banner tone="error">{t(key())}</Banner>}</Show>
        </Fold>
      </div>
    );
  }

  // In solo_local posture, Space-scoped Labs fold into Preferences alongside
  // User-scoped Labs; everywhere else Preferences shows only User-scoped Labs.
  const preferenceLabs = () => {
    const all = props.labs ?? [];
    return props.soloLocal ? all : all.filter((lab) => lab.scope === "user");
  };

  function labsGroup() {
    return (
      <LabsGroup
        title={t("settings.labs.title")}
        note={props.soloLocal ? t("settings.labs.solo.note") : t("settings.labs.personal.note")}
        labs={preferenceLabs()}
        status={props.flagsStatus ?? "ready"}
        busy={props.busy}
        soloLocal={props.soloLocal ?? false}
        memberCount={props.memberCount ?? 1}
        copyMap={props.labCopy}
        onSetLab={props.onSetLab}
        onRetry={props.onRetryFlags}
      />
    );
  }

  function browserGroups() {
    return (
      <>
        <div class="settings-group">
          <h3 class="settings-group__title">{t("settings.preferences.browser")}</h3>
          <div class="rows">
            {appearanceRow()}
            {languageRow()}
            {timeZoneRow()}
          </div>
        </div>
        {syncedGroup()}
        {labsGroup()}
      </>
    );
  }

  function appGroups() {
    return (
      <>
        <div class="settings-group">
          <h3 class="settings-group__title">{t("settings.preferences.app")}</h3>
          <p class="settings-group__note">{t("settings.preferences.app.note")}</p>
          <div class="rows">
            {languageRow()}
            {timeZoneRow()}
          </div>
        </div>

        <div class="settings-group">
          <h3 class="settings-group__title">{t("settings.preferences.display")}</h3>
          <p class="settings-group__note">{t("settings.preferences.display.note")}</p>
          <div class="rows">{appearanceRow()}</div>
        </div>
        {syncedGroup()}
        {labsGroup()}
      </>
    );
  }

  // Only the scope the page actually runs in is built, so a browser never
  // mounts the desktop rows and the app never mounts the browser group.
  const groups = createMemo(() => (desktop() ? appGroups() : browserGroups()));

  return (
    <Show when={props.shown}>
      <section class="settings-section settings-section--preferences">
        <h2 class="settings-section__title">{t("settings.section.preferences")}</h2>
        {groups()}
      </section>
    </Show>
  );
}
