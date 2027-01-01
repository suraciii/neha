/** Whether this window is the Electron shell rather than a plain browser. */
export function isDesktopShell(): boolean {
  if (typeof window === "undefined") return false;
  return (window as Window & { nehaDesktop?: unknown }).nehaDesktop !== undefined;
}

/**
 * Whether this is an Android system WebView, the shell the APK runs the
 * client in. The WebView marks itself with `wv` in the user agent; the Space
 * page gets no native bridge to ask.
 */
export function isAndroidWebView(userAgent: string): boolean {
  return /Android/i.test(userAgent) && /(?:^|[;\s])wv[;)]/i.test(userAgent);
}
