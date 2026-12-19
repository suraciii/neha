// Native desktop notifications.
//
// The Electron shell has no Web Push. Its page reports the notification-worthy
// events the Space already sends it; the shell's main process draws the system
// notification and opens the named Conversation when the User clicks it. The
// page applies the User's mutes and the focused-window rule before it asks.
import { type DesktopNotification, spacePageBridge } from "@/shared/desktop";

/** Whether this window is a Space page inside the Electron shell. */
export function nativeNotificationsAvailable(): boolean {
  return typeof window !== "undefined" && spacePageBridge()?.notify !== undefined;
}

/**
 * Whether the User is looking at this window now. A focused desktop window
 * already shows the result on screen, so it takes no system notification; the
 * Space's own push suppression stays authoritative for every other device.
 */
export function windowIsWatched(): boolean {
  if (typeof document === "undefined") return false;
  return document.visibilityState === "visible" && document.hasFocus();
}

/** Asks the shell to show one native notification. */
export function showNativeNotification(notification: DesktopNotification): void {
  try {
    spacePageBridge()?.notify?.(notification);
  } catch {
    // A shell that refuses a notice leaves the Chat untouched.
  }
}
