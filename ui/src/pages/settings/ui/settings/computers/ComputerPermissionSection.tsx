// A Local Computer's device permissions: whether the machine answered, what
// each permission currently holds, and the native guides the shell can open.
import { For, Show } from "solid-js";
import type { Computer } from "@/shared/api";
import { permissionKind, permissionState, t } from "@/shared/i18n";
import { isWindowsComputer } from "@/shared/lib/computers";
import { invalidArgumentReason } from "@/shared/lib/errors";
import Icon from "@/shared/ui/Icon";
import { deviceSummary } from "./presentation";
import type { ComputersSectionProps, PermissionDetailState } from "./types";

interface ComputerPermissionSectionProps {
  computer: Computer;
  openDevice: () => string | null;
  onToggleDevice: (computer: string) => void;
  selectedId: () => string | null;
  permission: PermissionDetailState;
  localAppControlEnabled?: boolean;
  onRequestPermission?: ComputersSectionProps["onRequestPermission"];
}

export default function ComputerPermissionSection(props: ComputerPermissionSectionProps) {
  const { permissionBusy, setPermissionBusy, permissionFeedback, setPermissionFeedback } =
    props.permission;
  // Read the parent's Computer through an accessor so the detail follows a
  // refreshed record instead of pinning the first object it was rendered with.
  const computer = () => props.computer;
  const canGuidePermission = (computer: Computer, permission: { kind: string; state: string }) =>
    props.onRequestPermission !== undefined &&
    computer.kind === "local" &&
    computer.online === true &&
    permission.state !== "granted" &&
    (permission.kind === "accessibility" || permission.kind === "screen_recording");

  async function requestPermission(computer: Computer, permission: string, openSettings: boolean) {
    if (props.onRequestPermission === undefined || permissionBusy() !== null) return;
    const key = `${computer.id}:${permission}:${openSettings ? "settings" : "guide"}`;
    setPermissionBusy(key);
    setPermissionFeedback(null);
    try {
      const message = await props.onRequestPermission(computer, permission, openSettings);
      if (props.selectedId() === computer.id) {
        setPermissionFeedback(
          message !== ""
            ? message
            : t(
                openSettings
                  ? "computer.permissions.settingsOpened"
                  : "computer.permissions.guideOpened",
              ),
        );
      }
    } catch (reason) {
      if (props.selectedId() === computer.id) {
        setPermissionFeedback(invalidArgumentReason(reason) ?? t("computer.permissions.failed"));
      }
    } finally {
      if (props.selectedId() === computer.id) setPermissionBusy(null);
    }
  }

  function renderPermission() {
    return (
      <Show when={computer().kind === "local"}>
        <div class="computer-device__permission-block">
          <button
            class="computer-device__permission"
            type="button"
            aria-expanded={props.openDevice() === computer().id ? "true" : "false"}
            aria-controls={`computer-device-${computer().id}`}
            onClick={() => props.onToggleDevice(computer().id)}
          >
            <Icon name="shield" size="sm" />
            <span class="computer-device__permission-label">
              {t("settings.computers.device.title")}
            </span>
            <span class="computer-device__permission-summary">{deviceSummary(computer())}</span>
            <Icon
              name={props.openDevice() === computer().id ? "chevron-up" : "chevron-down"}
              size="sm"
              class="computer-device__permission-chevron"
            />
          </button>
          <Show when={props.openDevice() === computer().id}>
            <div class="computer-device__permission-detail" id={`computer-device-${computer().id}`}>
              <Show
                when={(computer().permissions?.length ?? 0) > 1 || computer().sandboxed !== true}
              >
                <ul class="computer-device__permissions">
                  <For each={computer().permissions ?? []}>
                    {(permission) => {
                      const guideKey = () => `${computer().id}:${permission.kind}:guide`;
                      const settingsKey = () => `${computer().id}:${permission.kind}:settings`;
                      return (
                        <li class="computer-device__permission-row">
                          <span>
                            {permissionKind(permission.kind)} · {permissionState(permission.state)}
                          </span>
                          <Show when={canGuidePermission(computer(), permission)}>
                            <span class="computer-device__permission-actions">
                              <button
                                type="button"
                                class="computer-device__permission-action"
                                disabled={permissionBusy() !== null}
                                onClick={() =>
                                  void requestPermission(computer(), permission.kind, false)
                                }
                              >
                                {permissionBusy() === guideKey()
                                  ? t("computer.permissions.opening")
                                  : t("computer.permissions.request")}
                              </button>
                              <button
                                type="button"
                                class="computer-device__permission-action"
                                disabled={permissionBusy() !== null}
                                onClick={() =>
                                  void requestPermission(computer(), permission.kind, true)
                                }
                              >
                                {permissionBusy() === settingsKey()
                                  ? t("computer.permissions.opening")
                                  : t("computer.permissions.openSettings")}
                              </button>
                            </span>
                          </Show>
                        </li>
                      );
                    }}
                  </For>
                </ul>
                <Show
                  when={
                    isWindowsComputer(computer()) &&
                    (computer().permissions ?? []).some((permission) =>
                      canGuidePermission(computer(), permission),
                    )
                  }
                >
                  <p class="computer-device__permission-hint">
                    {t("computer.permissions.windowsHint")}
                  </p>
                </Show>
                <Show when={permissionFeedback()}>
                  {(feedback) => (
                    <p class="computer-device__permission-feedback" role="status">
                      {feedback()}
                    </p>
                  )}
                </Show>
              </Show>
              <Show when={props.localAppControlEnabled === true}>
                <p>
                  {t("computer.appControl.title")} ·{" "}
                  {computer().app_control
                    ? `${t("computer.appControl.available")} · ${t("computer.appControl.ownerOnly")}`
                    : t("computer.appControl.unavailable")}
                </p>
              </Show>
              <Show when={computer().sandboxed !== true}>
                <p>
                  {computer().sandboxed === false
                    ? t("settings.computers.device.machineBoundary")
                    : t("settings.computers.device.unknownBoundary")}
                </p>
              </Show>
            </div>
          </Show>
        </div>
      </Show>
    );
  }

  return renderPermission();
}
