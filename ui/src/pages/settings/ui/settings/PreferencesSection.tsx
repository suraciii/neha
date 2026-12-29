import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  BoardView,
  Bot,
  DeploymentConfig,
  Group,
  InFlightMode,
  LabFlagView,
  NotificationScope,
  SpaceLimitsView,
} from "@/shared/api";
import {
  acceleratorFromKeyEvent,
  type CompanionSettings,
  formatAccelerator,
  spacePageBridge,
} from "@/shared/desktop";
import {
  dictationPolishEnabled,
  setDictationPolishEnabled,
  setVoiceSessionMode,
  type VoiceSessionMode,
  voiceSessionMode,
} from "@/shared/dictation";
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
import { resetAndReloadApp } from "@/shared/lib/browser";
import { knownLabs, LAB_COPY, type LabCopyEntry } from "@/shared/lib/flags";
import { setTheme, type ThemePreference, themePreference } from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import { Select } from "@/shared/ui/Field";
import Icon, { type IconName } from "@/shared/ui/Icon";
import Radio from "@/shared/ui/Radio";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import SwitchRow from "@/shared/ui/SwitchRow";
import type { PreferencesFocusAnchor } from "../../model/route";
import type { SpaceLimitsPatch, SpaceLimitsSaveResult } from "../../model/store";
import ConcurrencyLimitsFold from "./ConcurrencyLimitsFold";
import DevicePushSetting, { type DevicePushSettingController } from "./DevicePushSetting";
import LabsGroup, { type LabsFlagsStatus } from "./LabsGroup";
import SpaceNameEditor from "./SpaceNameEditor";
import type { createNotificationsSectionState } from "./sectionState";
import TimeZonePicker from "./TimeZonePicker";
import "./SettingsGroup.css";
import "./PreferencesSection.css";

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

export type { PreferencesFocusAnchor } from "../../model/route";

export interface PreferencesSectionProps {
  shown: boolean;
  inFlightMode: InFlightMode;
  busy: boolean;
  onInFlightMode: (mode: InFlightMode) => Promise<boolean>;
  onNote: (key: MessageKey | null) => void;
  soloLocal?: boolean;
  memberCount?: number;
  spaceLimits?: SpaceLimitsView | null;
  canEditSpaceLimits?: boolean;
  onSetSpaceLimits?: (patch: SpaceLimitsPatch) => Promise<SpaceLimitsSaveResult>;
  labs?: readonly LabFlagView[];
  flagsStatus?: LabsFlagsStatus;
  labCopy?: Readonly<Record<string, LabCopyEntry>>;
  onSetLab?: (key: string, enabled: boolean | null) => Promise<boolean>;
  onRetryFlags?: () => Promise<void>;
  /** Dialog-owned Labs disable confirmation so section switches disarm it. */
  armedDisable?: () => string | null;
  setArmedDisable?: (key: string | null) => void;
  /** The Space's name, shown beside the Owner's rename in a solo Local Space. */
  spaceName?: string | null;
  spaceNameDraft?: () => string | null;
  onSpaceNameDraft?: (value: string | null) => void;
  canRenameSpace?: boolean;
  onRenameSpace?: (name: string) => Promise<boolean>;
  /** Dialog-owned notification state so a mute write survives pane switches. */
  notificationsState: ReturnType<typeof createNotificationsSectionState>;
  spaceMuted: boolean;
  onSpaceMuted: (muted: boolean) => Promise<boolean>;
  devicePush: DevicePushSettingController;
  /** The Deployment this page resolved, which lets the iOS notification note
   * open the Add to Home Screen steps. Absent keeps the note alone. */
  deployment?: DeploymentConfig | null;
  bots?: Bot[];
  boards?: BoardView[];
  groups?: Group[];
  notificationMuted?: (scope: NotificationScope) => boolean;
  notificationBusy?: (scope: NotificationScope) => boolean;
  onNotificationMute?: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  /** The folded group a deep link inside Preferences lands on. */
  focusAnchor?: PreferencesFocusAnchor | null;
  /** A monotonic request number so repeating the same anchor re-triggers it. */
  focusAnchorRequest?: number;
  /** Optional reload callback override for tests; defaults to resetAndReloadApp. */
  onReloadApp?: () => Promise<boolean>;
}

export default function PreferencesSection(props: PreferencesSectionProps) {
  const [error, setError] = createSignal<MessageKey | null>(null);
  const [sendingOpen, setSendingOpen] = createSignal(false);
  const [concurrencyOpen, setConcurrencyOpen] = createSignal(false);
  const [reloadingApp, setReloadingApp] = createSignal(false);
  const [reloadFailed, setReloadFailed] = createSignal(false);
  const [polish, setPolish] = createSignal(dictationPolishEnabled());
  const [voiceMode, setVoiceMode] = createSignal<VoiceSessionMode>(voiceSessionMode());
  const [companion, setCompanion] = createSignal<CompanionSettings | null>(null);
  const [companionBusy, setCompanionBusy] = createSignal(false);
  const [recordingShortcut, setRecordingShortcut] = createSignal(false);
  const [shortcutFeedback, setShortcutFeedback] = createSignal<MessageKey | null>(null);
  const {
    busy: notificationsBusy,
    setBusy: setNotificationsBusy,
    error: notificationsError,
    setError: setNotificationsError,
  } = props.notificationsState;

  createEffect(
    () => props.shown,
    (shown) => {
      setReloadFailed(false);
      if (!shown) {
        setSendingOpen(false);
        setConcurrencyOpen(false);
        setRecordingShortcut(false);
        setShortcutFeedback(null);
        return;
      }
      const bridge = spacePageBridge();
      if (!bridge || typeof bridge.getCompanionSettings !== "function") return;
      let active = true;
      void bridge
        .getCompanionSettings()
        .then((settings) => {
          if (active && settings) setCompanion(settings);
        })
        .catch(() => {});
      const stop = bridge.onCompanionSettingsChanged?.((next) => {
        if (active) setCompanion(next);
      });
      return () => {
        active = false;
        stop?.();
      };
    },
  );

  async function saveCompanion(patch: {
    enabled?: boolean;
    orbVisible?: boolean;
    shortcut?: string | null;
    resetShortcut?: boolean;
  }): Promise<boolean> {
    const bridge = spacePageBridge();
    if (!bridge || typeof bridge.setCompanionSettings !== "function" || companionBusy()) {
      return false;
    }
    const previous = companion();
    if (previous) {
      const optimistic = { ...previous };
      if (typeof patch.enabled === "boolean") optimistic.enabled = patch.enabled;
      if (typeof patch.orbVisible === "boolean") optimistic.orbVisible = patch.orbVisible;
      setCompanion(optimistic);
    }
    setCompanionBusy(true);
    setShortcutFeedback(null);
    try {
      const res = await bridge.setCompanionSettings(patch);
      if (res?.settings) {
        setCompanion(res.settings);
      } else if (!res?.ok && previous) {
        setCompanion(previous);
      }
      if (!res?.ok && res?.code === "invalid_shortcut") {
        setShortcutFeedback("settings.companion.shortcut.invalid");
      }
      return res?.ok === true;
    } catch {
      if (previous) setCompanion(previous);
      return false;
    } finally {
      setCompanionBusy(false);
    }
  }

  createEffect(
    () => companion()?.enabled === true,
    (enabled) => {
      if (!enabled) {
        setRecordingShortcut(false);
        setShortcutFeedback(null);
      }
    },
  );

  createEffect(
    () => recordingShortcut(),
    (recording) => {
      if (!recording || typeof window === "undefined") return;
      const onKeyDown = (event: KeyboardEvent) => {
        event.preventDefault();
        event.stopPropagation();
        if (event.key === "Escape") {
          setRecordingShortcut(false);
          setShortcutFeedback(null);
          return;
        }
        const accel = acceleratorFromKeyEvent(event);
        if (!accel) {
          if (!["Control", "Alt", "Shift", "Meta", "AltGraph"].includes(event.key)) {
            setShortcutFeedback("settings.companion.shortcut.invalid");
          }
          return;
        }
        setRecordingShortcut(false);
        void saveCompanion({ shortcut: accel });
      };
      window.addEventListener("keydown", onKeyDown, true);
      return () => window.removeEventListener("keydown", onKeyDown, true);
    },
  );
  function changePolish(enabled: boolean) {
    setDictationPolishEnabled(enabled);
    setPolish(enabled);
  }
  function changeVoiceMode(mode: VoiceSessionMode) {
    setVoiceSessionMode(mode);
    setVoiceMode(mode);
  }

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

  async function toggleSpaceMute(enabled: boolean) {
    if (notificationsBusy()) return;
    setNotificationsBusy(true);
    setNotificationsError(false);
    const saved = await props.onSpaceMuted(!enabled);
    setNotificationsBusy(false);
    if (!saved) setNotificationsError(true);
  }

  async function unmute(scope: NotificationScope) {
    if (notificationsBusy() || props.notificationBusy?.(scope) || !props.onNotificationMute) return;
    setNotificationsError(false);
    let saved = false;
    try {
      saved = await props.onNotificationMute(scope, false);
    } catch {
      saved = false;
    }
    if (!saved) setNotificationsError(true);
  }

  const mutedObjects = createMemo(() => {
    const isMuted = props.notificationMuted;
    if (isMuted === undefined) return [];
    return [
      ...(props.bots ?? []).flatMap((bot) =>
        isMuted({ kind: "bot", bot: bot.id })
          ? [
              {
                scope: { kind: "bot", bot: bot.id } as NotificationScope,
                name: bot.name,
                kind: t("settings.notifications.muted.bot"),
              },
            ]
          : [],
      ),
      ...(props.boards ?? []).flatMap((board) =>
        isMuted({ kind: "board", board: board.board })
          ? [
              {
                scope: { kind: "board", board: board.board } as NotificationScope,
                name: board.name,
                kind: t("settings.notifications.muted.board"),
              },
            ]
          : [],
      ),
      ...(props.groups ?? []).flatMap((group) =>
        isMuted({ kind: "group", group: group.id })
          ? [
              {
                scope: { kind: "group", group: group.id } as NotificationScope,
                name: group.name,
                kind: t("settings.notifications.muted.group"),
              },
            ]
          : [],
      ),
    ];
  });

  // Notifications fold into Preferences after the device-local appearance
  // choices and before the Space-synced ones. Individual mutes appear only
  // when there is something to unmute: an empty list would be an empty box.
  function notificationsGroup() {
    return (
      <div class="settings-group" data-preferences-anchor="notifications">
        <h3 class="settings-group__title">{t("settings.section.notifications")}</h3>
        <div class="rows">
          <SwitchRow
            label={t("notify.space.label")}
            note={t("notify.space.note")}
            name="space_notifications"
            checked={!props.spaceMuted}
            status=""
            disabled={notificationsBusy()}
            onChange={(enabled) => void toggleSpaceMute(enabled)}
          />
        </div>
        <Show when={props.onNotificationMute !== undefined && mutedObjects().length > 0}>
          <Disclosure
            class="settings-fold"
            summaryClass="settings-fold__summary"
            summary={
              <span class="settings-fold__text">
                <span class="settings-fold__label">
                  {t("settings.notifications.muted.count", { count: mutedObjects().length })}
                </span>
              </span>
            }
          >
            <div class="rows">
              <For each={mutedObjects()}>
                {(item) => (
                  <div class="row">
                    <span class="row__text">
                      <span class="row__name">{item.name}</span>
                      <span class="row__meta">
                        {item.kind} · {t("settings.notifications.muted.scope")}
                      </span>
                    </span>
                    <Button
                      variant="quiet"
                      size="sm"
                      disabled={notificationsBusy() || props.notificationBusy?.(item.scope)}
                      onClick={() => void unmute(item.scope)}
                    >
                      {t("settings.notifications.muted.unmute")}
                    </Button>
                  </div>
                )}
              </For>
            </div>
          </Disclosure>
        </Show>
        <Show when={notificationsError()}>
          <p class="field__error" role="alert">
            {t("notify.error")}
          </p>
        </Show>
        <DevicePushSetting
          controller={props.devicePush}
          spaceMuted={props.spaceMuted}
          deployment={props.deployment}
        />
      </div>
    );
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

        <Show when={props.soloLocal && props.canRenameSpace && props.spaceName !== null}>
          <div class="settings-space-name">
            <SpaceNameEditor
              spaceName={props.spaceName ?? ""}
              draft={props.spaceNameDraft?.() ?? null}
              onDraft={(value) => props.onSpaceNameDraft?.(value)}
              canRename={props.canRenameSpace === true}
              busy={props.busy}
              onRename={props.onRenameSpace}
              onNote={props.onNote}
            />
          </div>
        </Show>

        <Disclosure
          class="settings-fold"
          summaryClass="settings-fold__summary"
          open={sendingOpen()}
          onToggle={setSendingOpen}
          summary={
            <>
              <span class="settings-fold__text">
                <span class="settings-fold__label">{t("settings.sending.choices")}</span>
              </span>
              <span class="settings-fold__value">{t(sendingChoice().label)}</span>
            </>
          }
        >
          <Show when={sendingOpen()}>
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
          </Show>
        </Disclosure>
        <Show when={props.soloLocal ? props.spaceLimits : null}>
          {(limits) => concurrencyFold(limits)}
        </Show>
      </div>
    );
  }

  function concurrencyFold(limits: () => SpaceLimitsView) {
    return (
      <ConcurrencyLimitsFold
        limits={limits()}
        open={concurrencyOpen()}
        onToggle={setConcurrencyOpen}
        canEdit={props.canEditSpaceLimits === true && props.onSetSpaceLimits !== undefined}
        busy={props.busy}
        onNote={props.onNote}
        onSetSpaceLimits={props.onSetSpaceLimits}
      />
    );
  }

  function spaceConcurrencyGroup() {
    return (
      <Show when={!props.soloLocal ? props.spaceLimits : null}>
        {(limits) => (
          <div class="settings-group">
            <h3 class="settings-group__title">{t("settings.concurrency.spaceGroup")}</h3>
            {concurrencyFold(limits)}
          </div>
        )}
      </Show>
    );
  }

  const companionSupported = createMemo(() => desktop() && companion()?.supported === true);
  const companionEnabled = createMemo(() => companionSupported() && companion()?.enabled === true);

  const desktopCompanionLab = createMemo((): LabFlagView | null => {
    if (!companionSupported()) return null;
    const enabled = companionEnabled();
    return {
      key: "desktop_companion",
      scope: "user",
      enabled,
      base_enabled: false,
      override_enabled: enabled ? true : undefined,
      can_edit: true,
      locked_off: false,
      reason: enabled ? "labs_opt_in" : "default",
    };
  });

  // In solo_local posture, Space-scoped Labs fold into Preferences alongside
  // User-scoped Labs; everywhere else Preferences shows only User-scoped Labs.
  // On supported desktop shells, append the device-local Desktop Companion lab.
  const preferenceLabs = () => {
    const all = props.labs ?? [];
    const scoped = props.soloLocal ? all : all.filter((lab) => lab.scope === "user");
    const localLab = desktopCompanionLab();
    return localLab ? [...scoped, localLab] : scoped;
  };

  // Outside a solo Local Space, Space-scoped Labs keep their own explicitly
  // labelled group directly below the personal list. Only Labs with registered
  // copy are visible, matching the Settings dialog's own Space Labs gate.
  const spaceLabs = createMemo(() => (props.labs ?? []).filter((lab) => lab.scope === "space"));
  const visibleSpaceLabs = createMemo(() => knownLabs(spaceLabs(), props.labCopy ?? LAB_COPY));
  const visiblePreferenceLabs = createMemo(() =>
    knownLabs(preferenceLabs(), props.labCopy ?? LAB_COPY),
  );

  // Both Labs groups can be mounted together and share the dialog's one armed
  // confirmation. Each group only recognizes a key from its own list; without
  // that, the other group's disarm effect would clear the confirmation the
  // moment the first group arms it.
  const personalArmedDisable = () => {
    const armed = props.armedDisable;
    if (!armed) return undefined;
    return () => {
      const key = armed();
      return key !== null && preferenceLabs().some((lab) => lab.key === key) ? key : null;
    };
  };
  const spaceArmedDisable = () => {
    const armed = props.armedDisable;
    if (!armed) return undefined;
    return () => {
      const key = armed();
      return key !== null && spaceLabs().some((lab) => lab.key === key) ? key : null;
    };
  };

  function handleSetPreferenceLab(key: string, enabled: boolean | null): Promise<boolean> {
    if (key === "desktop_companion") {
      return saveCompanion({ enabled: enabled === true });
    }
    return props.onSetLab ? props.onSetLab(key, enabled) : Promise.resolve(false);
  }

  function labsGroup() {
    // Keep all companion reactive reads inside JSX props so `groups` never
    // tracks `companion()` and never remounts `appGroups()` on companion edits.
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
        armedDisable={personalArmedDisable()}
        setArmedDisable={props.setArmedDisable}
        onSetLab={props.onSetLab || companionSupported() ? handleSetPreferenceLab : undefined}
        onRetry={props.onRetryFlags}
      />
    );
  }

  function spaceLabsGroup() {
    return (
      <Show when={!props.soloLocal && visibleSpaceLabs().length > 0}>
        <LabsGroup
          title={t("settings.labs.space.title")}
          note={
            (props.memberCount ?? 1) > 1
              ? t("settings.labs.space.note")
              : t("settings.labs.space.singleNote")
          }
          labs={spaceLabs()}
          status={props.flagsStatus ?? "ready"}
          busy={props.busy}
          soloLocal={props.soloLocal ?? false}
          memberCount={props.memberCount ?? 1}
          copyMap={props.labCopy}
          armedDisable={spaceArmedDisable()}
          setArmedDisable={props.setArmedDisable}
          onSetLab={props.onSetLab}
          onRetry={props.onRetryFlags}
        />
      </Show>
    );
  }

  const voiceRealtimeEnabled = () =>
    props.labs?.some((lab) => lab.key === "voice_realtime" && lab.enabled) ?? false;

  // Dictation runs through this device's own settings, so its preference sits
  // in its own group below the Space-synced sending choice.
  function voiceGroup() {
    return (
      <div class="settings-group">
        <h3 class="settings-group__title">{t("settings.voice.group")}</h3>
        <p class="settings-group__note">{t("settings.voice.group.note")}</p>
        <div class="rows">
          <Show when={voiceRealtimeEnabled()}>
            <DetailRow label={t("settings.voice.sessionMode")} class="detail-row--inline">
              <SegmentedControl<VoiceSessionMode>
                label={t("settings.voice.sessionMode")}
                value={voiceMode()}
                items={[
                  {
                    value: "hands_free",
                    label: t("settings.voice.sessionMode.handsFree"),
                  },
                  {
                    value: "push_to_talk",
                    label: t("settings.voice.sessionMode.pushToTalk"),
                  },
                ]}
                onChange={changeVoiceMode}
              />
            </DetailRow>
          </Show>
          <SwitchRow
            label={t("settings.voice.polish")}
            note={t("settings.voice.polishHint")}
            name="dictation_polish"
            checked={polish()}
            status=""
            onChange={changePolish}
          />
        </div>
      </div>
    );
  }

  async function handleReloadApp(): Promise<void> {
    if (reloadingApp()) return;
    setReloadingApp(true);
    setReloadFailed(false);
    const started = await (props.onReloadApp ?? resetAndReloadApp)();
    if (!started) {
      setReloadingApp(false);
      if (props.shown) setReloadFailed(true);
    }
  }

  function reloadGroup() {
    return (
      <div class="settings-group" data-preferences-anchor="reload">
        <div class="rows">
          <DetailRow
            label={t("settings.preferences.reload.title")}
            note={t("settings.preferences.reload.note")}
            class="detail-row--inline"
          >
            <Button
              variant="quiet"
              size="sm"
              disabled={reloadingApp()}
              onClick={() => void handleReloadApp()}
            >
              {reloadingApp() ? t("outdated.reloading") : t("settings.preferences.reload.action")}
            </Button>
          </DetailRow>
        </div>
        <Show when={reloadFailed()}>
          <p class="field__error" role="alert">
            {t("outdated.failed")}
          </p>
        </Show>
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
          </div>
        </div>
        {notificationsGroup()}
        {syncedGroup()}
        {spaceConcurrencyGroup()}
        {voiceGroup()}
        {labsGroup()}
        {spaceLabsGroup()}
        {reloadGroup()}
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
        <Show when={companion()?.supported && companion()?.enabled ? companion() : null}>
          {(settings) => (
            <div class="settings-group" data-preferences-anchor="companion">
              <h3 class="settings-group__title">{t("settings.companion.title")}</h3>
              <p class="settings-group__note">{t("settings.companion.note")}</p>
              <div class="rows">
                <SwitchRow
                  label={t("settings.companion.orb")}
                  note={t("settings.companion.orb.note")}
                  name="companion_orb"
                  checked={settings().orbVisible}
                  status=""
                  disabled={companionBusy()}
                  onChange={(enabled) => void saveCompanion({ orbVisible: enabled })}
                />
                <DetailRow
                  label={t("settings.companion.shortcut")}
                  note={t("settings.companion.shortcut.note")}
                  class="detail-row--inline"
                >
                  <div class="companion-shortcut-controls">
                    <span class="companion-shortcut-key">
                      {recordingShortcut()
                        ? t("settings.companion.shortcut.recording")
                        : settings().effectiveShortcut
                          ? formatAccelerator(settings().effectiveShortcut)
                          : t("settings.companion.shortcut.off")}
                    </span>
                    <Button
                      variant="quiet"
                      size="sm"
                      disabled={companionBusy()}
                      onClick={() => {
                        setShortcutFeedback(null);
                        setRecordingShortcut((on) => !on);
                      }}
                    >
                      {recordingShortcut()
                        ? t("settings.companion.shortcut.cancel")
                        : t("settings.companion.shortcut.change")}
                    </Button>
                    <Show when={settings().effectiveShortcut !== ""}>
                      <Button
                        variant="quiet"
                        size="sm"
                        disabled={companionBusy()}
                        onClick={() => {
                          setRecordingShortcut(false);
                          void saveCompanion({ shortcut: "" });
                        }}
                      >
                        {t("settings.companion.shortcut.clear")}
                      </Button>
                    </Show>
                    <Show when={settings().shortcut !== null}>
                      <Button
                        variant="quiet"
                        size="sm"
                        disabled={companionBusy()}
                        onClick={() => {
                          setRecordingShortcut(false);
                          void saveCompanion({ resetShortcut: true });
                        }}
                      >
                        {t("settings.companion.shortcut.reset")}
                      </Button>
                    </Show>
                  </div>
                </DetailRow>
              </div>
              <Show when={shortcutFeedback()}>
                {(key) => (
                  <p class="field__error" role="alert">
                    {t(key())}
                  </p>
                )}
              </Show>
              <Show when={settings().shortcutError === "conflict"}>
                <Banner tone="warning">{t("settings.companion.shortcut.conflict")}</Banner>
              </Show>
            </div>
          )}
        </Show>
        {notificationsGroup()}
        {syncedGroup()}
        {spaceConcurrencyGroup()}
        {voiceGroup()}
        {labsGroup()}
        {spaceLabsGroup()}
        {reloadGroup()}
      </>
    );
  }

  // Only the scope the page actually runs in is built, so a browser never
  // mounts the desktop rows and the app never mounts the browser group.
  const groups = createMemo(() => (desktop() ? appGroups() : browserGroups()));

  let section: HTMLElement | undefined;

  function scrollToAnchor(anchor: PreferencesFocusAnchor): boolean {
    if (!section) return false;
    if (anchor === "concurrency") {
      const target = section.querySelector<HTMLElement>('[data-preferences-anchor="concurrency"]');
      if (!target) return false;
      target.scrollIntoView?.({ block: "start", behavior: "smooth" });
      return true;
    }
    if (anchor === "notifications" || anchor === "companion") {
      const target = section.querySelector<HTMLElement>(`[data-preferences-anchor="${anchor}"]`);
      if (!target) return false;
      target.scrollIntoView?.({ block: "start" });
      return true;
    }
    const title =
      anchor === "space-labs" ? t("settings.labs.space.title") : t("settings.labs.title");
    const target = Array.from(section.querySelectorAll<HTMLElement>(".settings-policies")).find(
      (group) => group.querySelector(".settings-group__title")?.textContent?.trim() === title,
    );
    if (!target) return false;
    target.scrollIntoView?.({ block: "start" });
    return true;
  }

  const anchorReady = (): boolean => {
    const anchor = props.focusAnchor ?? null;
    if (anchor === "concurrency") return props.spaceLimits != null;
    if (anchor === "companion") return companionEnabled();
    if (anchor === "space-labs") return !props.soloLocal && visibleSpaceLabs().length > 0;
    if (anchor === "labs") {
      return visiblePreferenceLabs().length > 0 || (props.flagsStatus ?? "ready") === "error";
    }
    return anchor !== null;
  };

  let scrolledFor: string | null = null;

  createEffect(
    () =>
      [props.shown, props.focusAnchor === "concurrency", props.focusAnchorRequest ?? 0] as const,
    ([shown, focus]) => {
      if (shown && focus) setConcurrencyOpen(true);
    },
  );

  // A deep link into the folded Notifications or Space Labs panes lands on its
  // group inside Preferences. Only the pane scrolls; the route keeps history.
  // Labs load asynchronously after a cold deep link, so wait until the target
  // group is mounted and scroll at most once per visit to that anchor.
  createEffect(
    () => ({
      shown: props.shown,
      anchor: props.focusAnchor ?? null,
      request: props.focusAnchorRequest ?? 0,
      ready: anchorReady(),
    }),
    ({ shown, anchor, request, ready }) => {
      if (!shown || anchor === null) {
        scrolledFor = null;
        return;
      }
      const key = `${anchor}:${request}`;
      if (!ready || scrolledFor === key) return;
      queueMicrotask(() => {
        if (
          !props.shown ||
          (props.focusAnchor ?? null) !== anchor ||
          (props.focusAnchorRequest ?? 0) !== request ||
          scrolledFor === key
        )
          return;
        if (scrollToAnchor(anchor)) scrolledFor = key;
      });
    },
  );

  return (
    <Show when={props.shown}>
      <section class="settings-section settings-section--preferences" ref={section}>
        <h2 class="settings-section__title">{t("settings.section.preferences")}</h2>
        {groups()}
      </section>
    </Show>
  );
}
