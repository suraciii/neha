import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import type { ApprovalMode, InFlightMode } from "@/shared/api";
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
import { runDetailsEnabled, setRunDetailsEnabled } from "@/shared/lib/runDetails";
import { setTheme, type ThemePreference, themePreference } from "@/shared/lib/theme";
import Banner from "@/shared/ui/Banner";
import CheckRow from "@/shared/ui/CheckRow";
import DetailRow from "@/shared/ui/DetailRow";
import Icon, { type IconName } from "@/shared/ui/Icon";
import Radio from "@/shared/ui/Radio";
import SegmentedControl from "@/shared/ui/SegmentedControl";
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

const APPROVAL_CHOICES: Record<
  ApprovalMode,
  {
    label: MessageKey;
    /** One line that answers "what happens now" while the choice is folded. */
    summary: MessageKey;
    hint: MessageKey;
    icon: IconName;
  }
> = {
  standard: {
    label: "settings.approvals.standard",
    summary: "settings.approvals.standard.summary",
    hint: "settings.approvals.standard.hint",
    icon: "shield",
  },
  never_ask: {
    label: "settings.approvals.neverAsk",
    summary: "settings.approvals.neverAsk.summary",
    hint: "settings.approvals.neverAsk.hint",
    icon: "pause",
  },
  auto: {
    label: "settings.approvals.auto",
    summary: "settings.approvals.auto.summary",
    hint: "settings.approvals.auto.hint",
    icon: "eye",
  },
};
const APPROVAL_ORDER: ApprovalMode[] = ["standard", "never_ask", "auto"];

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
  approvalMode: ApprovalMode;
  autoReviewAvailable: boolean | null;
  busy: boolean;
  onInFlightMode: (mode: InFlightMode) => Promise<boolean>;
  onApprovalMode: (mode: ApprovalMode) => Promise<boolean>;
  onNote: (key: MessageKey | null) => void;
}) {
  const [error, setError] = createSignal<MessageKey | null>(null);
  const [approvalError, setApprovalError] = createSignal<MessageKey | null>(null);
  const [sendingOpen, setSendingOpen] = createSignal(false);
  const [approvalsOpen, setApprovalsOpen] = createSignal(false);
  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown) {
        setSendingOpen(false);
        setApprovalsOpen(false);
      }
    },
  );

  // The desktop shell keeps language and time zone in its own file, away from
  // any Space origin, so the page states that scope only when it is running in
  // the app.
  const desktop = () =>
    typeof window !== "undefined" && typeof window.nehaDesktop?.getPreferences === "function";

  let approvalGroup: HTMLDivElement | undefined;

  const sendingChoice = () => SENDING_CHOICES[props.inFlightMode];
  const approvalChoice = () => APPROVAL_CHOICES[props.approvalMode];
  // Auto review has no review model in this Space yet; the folded summary and
  // the option itself say what runs instead, before the User can choose it.
  const autoUnavailable = () =>
    props.approvalMode === "auto" && props.autoReviewAvailable === false;
  const approvalSummary = () =>
    autoUnavailable() ? t("settings.approvals.unavailable") : t(approvalChoice().summary);
  const hintOf = (mode: ApprovalMode) =>
    mode === "auto" && props.autoReviewAvailable === false
      ? t("settings.approvals.unavailable")
      : t(APPROVAL_CHOICES[mode].hint);

  async function chooseInFlightMode(mode: InFlightMode) {
    const saved = await props.onInFlightMode(mode);
    setError(saved ? null : "settings.sending.error");
  }

  async function chooseApprovalMode(mode: ApprovalMode) {
    const saved = await props.onApprovalMode(mode);
    setApprovalError(saved ? null : "settings.approvals.error");
    if (!saved && approvalGroup) {
      // The browser already moved the native radio. Put the group back on the
      // mode the server confirmed, so a refused write cannot look applied.
      for (const input of approvalGroup.querySelectorAll<HTMLInputElement>(
        'input[name="approval_mode"]',
      )) {
        input.checked = input.value === props.approvalMode;
      }
    }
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
        <select
          class="input input--sm select--inline"
          name="language"
          aria-label={t("settings.preferences.language")}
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
        </select>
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

  function runDetailsRow() {
    return (
      <CheckRow
        label={t("settings.runDetails.label")}
        name="run_details"
        checked={runDetailsEnabled()}
        status={
          runDetailsEnabled() ? t("settings.general.state.on") : t("settings.general.state.off")
        }
        onChange={setRunDetailsEnabled}
      />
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

        <Fold
          label={t("settings.approvals.choices")}
          note={approvalsOpen() ? undefined : approvalSummary()}
          value={t(approvalChoice().label)}
          open={approvalsOpen()}
          onToggle={() => setApprovalsOpen(!approvalsOpen())}
        >
          <div
            ref={approvalGroup}
            class="rows"
            role="radiogroup"
            aria-label={t("settings.approvals.choices")}
          >
            <For each={APPROVAL_ORDER}>
              {(mode) => (
                <Radio
                  class="row settings-choice"
                  name="approval_mode"
                  value={mode}
                  checked={props.approvalMode === mode}
                  disabled={props.busy}
                  onChange={() => void chooseApprovalMode(mode)}
                >
                  <span class="settings-choice__icon">
                    <Icon name={APPROVAL_CHOICES[mode].icon} size="sm" />
                  </span>
                  <span class="row__text">
                    <span class="row__name">{t(APPROVAL_CHOICES[mode].label)}</span>
                    <span class="row__meta">{hintOf(mode)}</span>
                  </span>
                </Radio>
              )}
            </For>
          </div>
          <Show when={approvalError()}>{(key) => <Banner tone="error">{t(key())}</Banner>}</Show>
        </Fold>
      </div>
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
            {runDetailsRow()}
          </div>
        </div>
        {syncedGroup()}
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
          <div class="rows">
            {appearanceRow()}
            {runDetailsRow()}
          </div>
        </div>
        {syncedGroup()}
      </>
    );
  }

  // Only the scope the page actually runs in is built, so a browser never
  // mounts the desktop rows and the app never mounts the browser group.
  const groups = createMemo(() => (desktop() ? appGroups() : browserGroups()));

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.preferences")}</h2>
        {groups()}
      </section>
    </Show>
  );
}
