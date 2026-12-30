// The Space page asks the Desktop shell to settle voice-call ownership before
// it opens a microphone session. The shell registers one handler while the
// companion bridge is installed; browser tabs without the shell get `null`
// and start the session directly.

export type DesktopVoicePreflight = (botId: string) => Promise<boolean> | null;

let preflight: DesktopVoicePreflight | null = null;
let release: (() => void) | null = null;
let cancel: (() => void) | null = null;

export function setDesktopVoicePreflight(
  handler: DesktopVoicePreflight | null,
  onRelease: (() => void) | null = null,
  onCancel: (() => void) | null = null,
): void {
  preflight = handler;
  release = onRelease;
  cancel = onCancel;
}

/**
 * Resolves `true` once the shell has stopped any previous call and granted this
 * page the microphone, `false` when another start superseded it or the shell
 * could not be reached. `null` means there is no Desktop shell to arbitrate.
 */
export function preflightDesktopVoiceStart(botId: string): Promise<boolean> | null {
  return preflight?.(botId) ?? null;
}

/** Releases a granted reservation or cancels one still waiting. */
export function releaseDesktopVoiceStart(): void {
  release?.();
}
