// A Local Computer's device permissions: whether the machine answered, what
// each permission currently holds, and the native guides the shell can open.
import { createEffect, createSignal, For, Show } from "solid-js";
import type { Computer } from "@/shared/api";
import { hasLockedDesktopSession, permissionKind, permissionState, t } from "@/shared/i18n";
import { isWindowsComputer } from "@/shared/lib/computers";
import { invalidArgumentReason } from "@/shared/lib/errors";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SwitchRow from "@/shared/ui/SwitchRow";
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
  onSetAppForegroundPolicy?: ComputersSectionProps["onSetAppForegroundPolicy"];
  onRevokeAppGrant?: ComputersSectionProps["onRevokeAppGrant"];
}

export default function ComputerPermissionSection(props: ComputerPermissionSectionProps) {
  const { permissionBusy, setPermissionBusy, permissionFeedback, setPermissionFeedback } =
    props.permission;
  const [armedAppRevoke, setArmedAppRevoke] = createSignal<string | null>(null);
  const [appAccessError, setAppAccessError] = createSignal<string | null>(null);
  const [appAccessSaved, setAppAccessSaved] = createSignal(false);
  const [foregroundDraft, setForegroundDraft] = createSignal<boolean | null>(null);
  // Read the parent's Computer through an accessor so the detail follows a
  // refreshed record instead of pinning the first object it was rendered with.
  const computer = () => props.computer;
  const canGuidePermission = (computer: Computer, permission: { kind: string; state: string }) =>
    props.onRequestPermission !== undefined &&
    computer.kind === "local" &&
    !isWindowsComputer(computer) &&
    computer.online === true &&
    permission.state !== "granted" &&
    (permission.kind === "accessibility" || permission.kind === "screen_recording");

  createEffect(
    () => computer().id,
    () => {
      setArmedAppRevoke(null);
      setAppAccessError(null);
      setAppAccessSaved(false);
      setForegroundDraft(null);
    },
  );

  const appPolicyKey = (computer: Computer) => `${computer.id}:app-foreground-policy`;
  const appRevokeKey = (computer: Computer, appId: string) => `${computer.id}:app:${appId}`;
  const foregroundConsent = () =>
    foregroundDraft() ?? computer().require_foreground_consent !== false;

  async function setForegroundPolicy(computer: Computer, requireForegroundConsent: boolean) {
    if (props.onSetAppForegroundPolicy === undefined || permissionBusy() !== null) return;
    const key = appPolicyKey(computer);
    setPermissionBusy(key);
    setPermissionFeedback(null);
    setAppAccessError(null);
    setAppAccessSaved(false);
    setForegroundDraft(requireForegroundConsent);
    try {
      const saved = await props.onSetAppForegroundPolicy(computer, requireForegroundConsent);
      if (props.selectedId() !== computer.id) return;
      if (saved) setAppAccessSaved(true);
      else setAppAccessError(t("settings.computers.apps.error"));
    } catch {
      if (props.selectedId() === computer.id) {
        setAppAccessError(t("settings.computers.apps.error"));
      }
    } finally {
      if (props.selectedId() === computer.id) {
        setPermissionBusy(null);
        setForegroundDraft(null);
      }
    }
  }

  async function revokeAppGrant(computer: Computer, appId: string) {
    if (props.onRevokeAppGrant === undefined || permissionBusy() !== null) return;
    const key = appRevokeKey(computer, appId);
    setPermissionBusy(key);
    setPermissionFeedback(null);
    setAppAccessError(null);
    setAppAccessSaved(false);
    try {
      const saved = await props.onRevokeAppGrant(computer, appId);
      if (props.selectedId() !== computer.id) return;
      if (saved) {
        setArmedAppRevoke(null);
        setAppAccessSaved(true);
      } else {
        setAppAccessError(t("settings.computers.apps.error"));
      }
    } catch {
      if (props.selectedId() === computer.id) {
        setAppAccessError(t("settings.computers.apps.error"));
      }
    } finally {
      if (props.selectedId() === computer.id) setPermissionBusy(null);
    }
  }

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
              <Show when={(computer().permissions?.length ?? 0) > 0}>
                <ul class="computer-device__permissions">
                  <For each={computer().permissions ?? []}>
                    {(permission) => {
                      const guideKey = () => `${computer().id}:${permission.kind}:guide`;
                      const settingsKey = () => `${computer().id}:${permission.kind}:settings`;
                      return (
                        <li class="computer-device__permission-row">
                          <span>
                            {permissionKind(permission.kind, isWindowsComputer(computer()))} ·{" "}
                            {permissionState(permission.state, isWindowsComputer(computer()))}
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
                    isWindowsComputer(computer()) && hasLockedDesktopSession(computer().permissions)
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
              <Show
                when={
                  computer().desktop_power?.keep_awake === true ||
                  computer().desktop_power?.prevent_auto_lock === true
                }
              >
                <ul class="computer-device__permissions">
                  <Show when={computer().desktop_power?.keep_awake === true}>
                    <li class="computer-device__permission-row">
                      <span>{t("computer.desktopPower.keepAwake")}</span>
                    </li>
                  </Show>
                  <Show when={computer().desktop_power?.prevent_auto_lock === true}>
                    <li class="computer-device__permission-row">
                      <span>{t("computer.desktopPower.preventAutoLock")}</span>
                    </li>
                  </Show>
                </ul>
              </Show>
              {/* App policy belongs to the permission detail once local app
                  control is enabled or standing app grants already exist. */}
              <Show
                when={
                  props.localAppControlEnabled === true || (computer().app_grants?.length ?? 0) > 0
                }
              >
                <SwitchRow
                  class="computer-device__app-policy"
                  name={`computer_app_foreground_policy_${computer().id}`}
                  label={t("settings.computers.apps.foregroundPolicy")}
                  checked={foregroundConsent()}
                  status={t(
                    foregroundConsent()
                      ? "settings.computers.apps.foregroundOn"
                      : "settings.computers.apps.foregroundOff",
                  )}
                  showStatus
                  disabled={permissionBusy() !== null}
                  onChange={
                    props.onSetAppForegroundPolicy === undefined
                      ? undefined
                      : (checked) => void setForegroundPolicy(computer(), checked)
                  }
                />
                <Show when={(computer().app_grants?.length ?? 0) > 0}>
                  <section class="computer-device__apps" aria-labelledby="computer-apps-title">
                    <h4 class="computer-device__apps-title" id="computer-apps-title">
                      {t("settings.computers.apps.title")}
                    </h4>
                    <ul class="computer-device__app-list">
                      <For each={computer().app_grants ?? []}>
                        {(grant) => (
                          <li class="computer-device__app-row">
                            <span class="computer-device__app-text">
                              <span class="computer-device__app-name">{grant.app_name}</span>
                              <span class="computer-device__app-state">
                                {t(
                                  grant.allow_foreground
                                    ? "settings.computers.apps.foreground"
                                    : "settings.computers.apps.background",
                                )}
                              </span>
                            </span>
                            <Show when={props.onRevokeAppGrant !== undefined}>
                              <InlineConfirm
                                armed={armedAppRevoke() === grant.app_id}
                                label={t("settings.computers.apps.revoke")}
                                ariaLabel={t("settings.computers.apps.revokeLabel", {
                                  name: grant.app_name,
                                })}
                                confirmLabel={t("settings.computers.apps.revoke")}
                                hint={t("settings.computers.apps.revokeHint", {
                                  name: grant.app_name,
                                })}
                                actionVariant="quiet"
                                actionSize="sm"
                                disabled={permissionBusy() !== null}
                                working={
                                  permissionBusy() === appRevokeKey(computer(), grant.app_id)
                                }
                                onArm={() => {
                                  setAppAccessError(null);
                                  setAppAccessSaved(false);
                                  setArmedAppRevoke(grant.app_id);
                                }}
                                onCancel={() => setArmedAppRevoke(null)}
                                onConfirm={() => revokeAppGrant(computer(), grant.app_id)}
                              />
                            </Show>
                          </li>
                        )}
                      </For>
                    </ul>
                  </section>
                </Show>
                <Show when={appAccessError()}>
                  {(message) => (
                    <p class="computer-device__app-error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
                <Show when={appAccessSaved()}>
                  <p class="computer-device__app-saved" role="status">
                    {t("settings.computers.apps.saved")}
                  </p>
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
