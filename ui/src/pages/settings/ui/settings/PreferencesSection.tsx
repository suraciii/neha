import { createSignal, For, Show } from "solid-js";
import type { ApprovalMode, InFlightMode } from "@/shared/api";
import {
  type Locale,
  locale,
  type MessageKey,
  SUPPORTED_LOCALES,
  setLocale,
  t,
} from "@/shared/i18n";
import { runDetailsEnabled, setRunDetailsEnabled } from "@/shared/lib/runDetails";
import { setTheme, type ThemePreference, themePreference } from "@/shared/lib/theme";
import CheckRow from "@/shared/ui/CheckRow";
import DetailRow from "@/shared/ui/DetailRow";
import Icon, { type IconName } from "@/shared/ui/Icon";
import SegmentedControl from "@/shared/ui/SegmentedControl";

const SENDING_CHOICES: {
  value: InFlightMode;
  label: MessageKey;
  hint: MessageKey;
  icon: IconName;
}[] = [
  {
    value: "steer",
    label: "settings.sending.steer",
    hint: "settings.sending.steer.hint",
    icon: "message",
  },
  {
    value: "queue",
    label: "settings.sending.queue",
    hint: "settings.sending.queue.hint",
    icon: "clock",
  },
];

const THEME_CHOICES: {
  value: ThemePreference;
  label: MessageKey;
  icon: IconName;
}[] = [
  { value: "system", label: "settings.appearance.system", icon: "monitor" },
  { value: "light", label: "settings.appearance.light", icon: "sun" },
  { value: "dark", label: "settings.appearance.dark", icon: "moon" },
];

const APPROVAL_CHOICES: {
  value: ApprovalMode;
  label: MessageKey;
  hint: MessageKey;
  icon: IconName;
}[] = [
  {
    value: "standard",
    label: "settings.approvals.standard",
    hint: "settings.approvals.standard.hint",
    icon: "shield",
  },
  {
    value: "never_ask",
    label: "settings.approvals.neverAsk",
    hint: "settings.approvals.neverAsk.hint",
    icon: "pause",
  },
  {
    value: "auto",
    label: "settings.approvals.auto",
    hint: "settings.approvals.auto.hint",
    icon: "eye",
  },
];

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

  async function chooseInFlightMode(mode: InFlightMode) {
    const saved = await props.onInFlightMode(mode);
    setError(saved ? null : "settings.sending.error");
  }

  async function chooseApprovalMode(mode: ApprovalMode, group: Element | null) {
    const saved = await props.onApprovalMode(mode);
    setApprovalError(saved ? null : "settings.approvals.error");
    if (!saved && group) {
      // The browser already moved the native radio. Put the group back on the
      // mode the server confirmed, so a refused write cannot look applied.
      for (const input of group.querySelectorAll<HTMLInputElement>('input[name="approval_mode"]')) {
        input.checked = input.value === props.approvalMode;
      }
    }
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.preferences")}</h2>

        <div class="settings-preferences__group">
          <div class="rows">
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
            <DetailRow label={t("settings.preferences.language")} class="detail-row--inline">
              <select
                class="input input--sm select--inline"
                name="language"
                aria-label={t("settings.preferences.language")}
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
            </DetailRow>
            <CheckRow
              label={t("settings.runDetails.label")}
              note={t("settings.runDetails.note")}
              name="run_details"
              checked={runDetailsEnabled()}
              status={
                runDetailsEnabled()
                  ? t("settings.general.state.on")
                  : t("settings.general.state.off")
              }
              onChange={setRunDetailsEnabled}
            />
          </div>
        </div>

        <div class="settings-preferences__group">
          <div class="settings-preferences__group-head">
            <h3 class="panel__subtitle">{t("settings.sending.choices")}</h3>
            <span class="badge badge--subtle">{t("settings.preferences.synced")}</span>
          </div>
          <div class="rows" role="radiogroup" aria-label={t("settings.sending.choices")}>
            <For each={SENDING_CHOICES}>
              {(choice) => (
                <label class="row settings-choice">
                  <span class="settings-choice__icon">
                    <Icon name={choice.icon} size="sm" />
                  </span>
                  <span class="row__text">
                    <span class="row__name">{t(choice.label)}</span>
                    <span class="row__meta">{t(choice.hint)}</span>
                  </span>
                  <input
                    class="settings-choice__input"
                    type="radio"
                    name="in_flight_mode"
                    value={choice.value}
                    checked={props.inFlightMode === choice.value}
                    disabled={props.busy}
                    onChange={() => void chooseInFlightMode(choice.value)}
                  />
                </label>
              )}
            </For>
          </div>
          <Show when={error()}>
            {(key) => (
              <p class="banner banner--error" role="alert">
                {t(key())}
              </p>
            )}
          </Show>
        </div>

        <div class="settings-preferences__group">
          <div class="settings-preferences__group-head">
            <h3 class="panel__subtitle">{t("settings.approvals.choices")}</h3>
            <span class="badge badge--subtle">{t("settings.preferences.synced")}</span>
          </div>
          <div class="rows" role="radiogroup" aria-label={t("settings.approvals.choices")}>
            <For each={APPROVAL_CHOICES}>
              {(choice) => (
                <label class="row settings-choice">
                  <span class="settings-choice__icon">
                    <Icon name={choice.icon} size="sm" />
                  </span>
                  <span class="row__text">
                    <span class="row__name">{t(choice.label)}</span>
                    <span class="row__meta">{t(choice.hint)}</span>
                  </span>
                  <input
                    class="settings-choice__input"
                    type="radio"
                    name="approval_mode"
                    value={choice.value}
                    checked={props.approvalMode === choice.value}
                    disabled={props.busy}
                    onChange={(event) =>
                      void chooseApprovalMode(
                        choice.value,
                        event.currentTarget.closest('[role="radiogroup"]'),
                      )
                    }
                  />
                </label>
              )}
            </For>
          </div>
          <Show when={approvalError()}>
            {(key) => (
              <p class="banner banner--error" role="alert">
                {t(key())}
              </p>
            )}
          </Show>
          <Show when={props.approvalMode === "auto" && props.autoReviewAvailable === false}>
            <p class="panel__note" role="status">
              {t("settings.approvals.unavailable")}
            </p>
          </Show>
        </div>
      </section>
    </Show>
  );
}
