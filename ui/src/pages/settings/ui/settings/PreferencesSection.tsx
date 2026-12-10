import { createSignal, For, Show } from "solid-js";
import type { ApprovalMode, InFlightMode } from "@/shared/api";
import { locale, type MessageKey, setLocale, t } from "@/shared/i18n";
import { runDetailsEnabled, setRunDetailsEnabled } from "@/shared/lib/runDetails";
import { setTheme, type ThemePreference, themePreference } from "@/shared/lib/theme";
import CheckRow from "@/shared/ui/CheckRow";
import Icon, { type IconName } from "@/shared/ui/Icon";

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
  hint?: MessageKey;
  icon: IconName;
}[] = [
  {
    value: "system",
    label: "settings.appearance.system",
    hint: "settings.appearance.system.hint",
    icon: "monitor",
  },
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
        <p class="settings-section__meta">{t("settings.preferences.note")}</p>

        <div class="settings-preferences__group">
          <h3 class="panel__subtitle">{t("settings.appearance.choices")}</h3>
          <div class="rows" role="radiogroup" aria-label={t("settings.appearance.choices")}>
            <For each={THEME_CHOICES}>
              {(choice) => (
                <label class="row settings-choice">
                  <span class="settings-choice__icon">
                    <Icon name={choice.icon} size="sm" />
                  </span>
                  <span class="row__text">
                    <span class="row__name">{t(choice.label)}</span>
                    <Show when={choice.hint}>
                      {(hint) => <span class="row__meta">{t(hint())}</span>}
                    </Show>
                  </span>
                  <input
                    class="settings-choice__input"
                    type="radio"
                    name="theme"
                    value={choice.value}
                    checked={themePreference() === choice.value}
                    onChange={() => setTheme(choice.value)}
                  />
                </label>
              )}
            </For>
          </div>
        </div>

        <div class="settings-preferences__group">
          <h3 class="panel__subtitle">{t("settings.preferences.language")}</h3>
          <p class="panel__note">{t("settings.preferences.language.note")}</p>
          <div class="rows" role="radiogroup" aria-label={t("settings.preferences.language")}>
            <label class="row settings-choice">
              <span class="settings-choice__icon">
                <Icon name="globe" size="sm" />
              </span>
              <span class="row__text">
                <span class="row__name">{t("locale.name.en")}</span>
              </span>
              <input
                class="settings-choice__input"
                type="radio"
                name="language"
                value="en-US"
                checked={locale() === "en-US"}
                onChange={() => setLocale("en-US")}
              />
            </label>
            <label class="row settings-choice">
              <span class="settings-choice__icon">
                <Icon name="globe" size="sm" />
              </span>
              <span class="row__text">
                <span class="row__name">{t("locale.name.zh")}</span>
              </span>
              <input
                class="settings-choice__input"
                type="radio"
                name="language"
                value="zh-CN"
                checked={locale() === "zh-CN"}
                onChange={() => setLocale("zh-CN")}
              />
            </label>
          </div>
        </div>

        <div class="settings-preferences__group">
          <h3 class="panel__subtitle">{t("settings.sending.choices")}</h3>
          <p class="panel__note">{t("settings.sending.stopNote")}</p>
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
          <h3 class="panel__subtitle">{t("settings.approvals.choices")}</h3>
          <p class="panel__note">{t("settings.approvals.note")}</p>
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

        <div class="settings-preferences__group">
          <div class="rows">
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
      </section>
    </Show>
  );
}
