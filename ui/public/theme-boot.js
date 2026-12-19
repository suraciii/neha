/* The reader's theme, applied before the client paints.
 *
 * A classic script that runs during the head parse, before the module graph and
 * before the stylesheet paints the light ground, so a reader who chose Dark
 * never sees a light flash. It names the theme on the document root, which is
 * where styles.css hangs the dark tokens, and moves the address-bar colour with
 * it.
 *
 * `ui/src/shared/lib/interaction/theme/theme.ts` owns the same rule while the page lives: it reads the
 * theme this script names, it stores a new choice under the same key, and it
 * follows the device when System is chosen. `ui/src/theme.test.ts` runs this
 * source against every choice and device preference, and compares the answer
 * with the module, so the two cannot part.
 */
(() => {
  var preference = "system";
  var stored = null;
  try {
    stored = window.localStorage.getItem("neha.theme");
    if (stored === "light" || stored === "dark") preference = stored;
  } catch (_) {
    // A browser that blocks storage follows the device, as System does.
  }
  var dark =
    preference === "dark" ||
    (preference === "system" &&
      typeof window.matchMedia === "function" &&
      window.matchMedia("(prefers-color-scheme: dark)").matches);
  document.documentElement.setAttribute("data-theme", dark ? "dark" : "light");
  var meta = document.querySelector('meta[name="theme-color"]');
  if (meta) meta.setAttribute("content", dark ? "#0d0d0d" : "#ffffff");
})();
