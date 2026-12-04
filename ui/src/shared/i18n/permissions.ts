import type { PlatformPermission } from "@/shared/api";
import { t } from "./i18n";

// Permission names arrive as platform identifiers. Keep unknown identifiers
// quiet rather than exposing protocol spelling as interface copy.
export function permissionKind(kind: string): string {
  switch (kind) {
    case "accessibility":
      return t("computer.permission.accessibility");
    case "screen_recording":
      return t("computer.permission.screenRecording");
    case "atspi":
      return t("computer.permission.atspi");
    case "portal_screencast":
      return t("computer.permission.portalScreencast");
    default:
      return t("computer.permission.other");
  }
}

// Only the states the client understands become words. An unfamiliar state is
// unknown, never granted: the Computer has not told this client it may proceed.
export function permissionState(state: string): string {
  if (state === "granted") return t("computer.permission.granted");
  if (state === "denied") return t("computer.permission.denied");
  return t("computer.permission.unknown");
}

export function permissionSummary(permissions: readonly PlatformPermission[]): string {
  return permissions
    .map((permission) => `${permissionKind(permission.kind)} ${permissionState(permission.state)}`)
    .join(" · ");
}
