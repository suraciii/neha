import { t } from "./i18n";

export interface PermissionLike {
  kind: string;
  state: string;
}

// Permission names arrive as platform identifiers. Keep unknown identifiers
// quiet rather than exposing protocol spelling as interface copy.
export function permissionKind(kind: string, isWindows = false): string {
  if (kind === "desktop_session" || (isWindows && kind === "accessibility")) {
    return t("computer.permission.desktopSession");
  }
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
export function permissionState(state: string, isWindows = false): string {
  if (state === "unlocked") return t("computer.permission.desktopActive");
  if (state === "locked") return t("computer.permission.desktopLocked");
  if (isWindows) {
    if (state === "granted") return t("computer.permission.desktopActive");
    if (state === "denied") return t("computer.permission.desktopLocked");
    return t("computer.permission.unknown");
  }
  if (state === "granted") return t("computer.permission.granted");
  if (state === "denied") return t("computer.permission.denied");
  return t("computer.permission.unknown");
}

// Whether a Windows Computer reported its interactive desktop session as
// locked. Both the daemon's accessibility denial and the model-facing
// desktop_session observation describe the same locked state.
export function hasLockedDesktopSession(
  permissions: readonly PermissionLike[] | null | undefined,
): boolean {
  return (permissions ?? []).some(
    (permission) =>
      (permission.kind === "accessibility" && permission.state === "denied") ||
      (permission.kind === "desktop_session" &&
        (permission.state === "locked" || permission.state === "denied")),
  );
}

// Whether a Windows Computer reported its interactive desktop session as
// active. An accessibility grant and an unlocked desktop_session agree.
export function hasActiveDesktopSession(
  permissions: readonly PermissionLike[] | null | undefined,
): boolean {
  return (permissions ?? []).some(
    (permission) =>
      (permission.kind === "desktop_session" &&
        (permission.state === "unlocked" || permission.state === "granted")) ||
      (permission.kind === "accessibility" && permission.state === "granted"),
  );
}
