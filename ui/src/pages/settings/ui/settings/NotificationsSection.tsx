import { For, Show } from "solid-js";
import type { BoardView, Bot, Group, NotificationScope } from "@/shared/api";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import SwitchRow from "@/shared/ui/SwitchRow";
import type { DevicePushSettingController } from "./DevicePushSetting";
import DevicePushSetting from "./DevicePushSetting";
import type { createNotificationsSectionState } from "./sectionState";
import "./SettingsGroup.css";
import "./NotificationsSection.css";

export default function NotificationsSection(props: {
  state: ReturnType<typeof createNotificationsSectionState>;
  shown: boolean;
  spaceMuted: boolean;
  onSpaceMuted: (muted: boolean) => Promise<boolean>;
  devicePush: DevicePushSettingController;
  bots?: Bot[];
  boards?: BoardView[];
  groups?: Group[];
  notificationMuted?: (scope: NotificationScope) => boolean;
  notificationBusy?: (scope: NotificationScope) => boolean;
  onNotificationMute?: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
}) {
  const { busy, setBusy, error, setError } = props.state;

  async function toggleSpaceMute(enabled: boolean) {
    if (busy()) return;
    setBusy(true);
    setError(false);
    const saved = await props.onSpaceMuted(!enabled);
    setBusy(false);
    if (!saved) setError(true);
  }

  async function unmute(scope: NotificationScope) {
    if (busy() || props.notificationBusy?.(scope) || !props.onNotificationMute) return;
    setError(false);
    let saved = false;
    try {
      saved = await props.onNotificationMute(scope, false);
    } catch {
      saved = false;
    }
    if (!saved) setError(true);
  }

  const mutedObjects = () => {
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
  };

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.notifications")}</h2>
        <div class="rows">
          <SwitchRow
            label={t("notify.space.label")}
            note={t("notify.space.note")}
            name="space_notifications"
            checked={!props.spaceMuted}
            status=""
            disabled={busy()}
            onChange={(enabled) => void toggleSpaceMute(enabled)}
          />
        </div>
        <Show when={props.notificationMuted && props.onNotificationMute}>
          <div class="settings-group">
            <h3 class="settings-group__title">{t("settings.notifications.muted.title")}</h3>
            <Show
              when={mutedObjects().length > 0}
              fallback={<p class="rows__empty">{t("settings.notifications.muted.empty")}</p>}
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
                        disabled={busy() || props.notificationBusy?.(item.scope)}
                        onClick={() => void unmute(item.scope)}
                      >
                        {t("settings.notifications.muted.unmute")}
                      </Button>
                    </div>
                  )}
                </For>
              </div>
            </Show>
          </div>
        </Show>
        <Show when={error()}>
          <p class="field__error" role="alert">
            {t("notify.error")}
          </p>
        </Show>
        <DevicePushSetting controller={props.devicePush} spaceMuted={props.spaceMuted} />
      </section>
    </Show>
  );
}
