// The floating Spaces picker overlay: its bounds, page URL, open/close
// lifecycle, layout with the active view, and row refresh.

const { CHANNELS } = require("../ipc-channels");
const { validLocale } = require("../i18n");
const { pickerBounds, pickerPageUrl } = require("./policies");

/**
 * @param {import("../shell-context").ShellDeps} deps
 */
function createWindowPicker({ ctx, lib }) {
  const { selection } = lib;

  /** Places the active view and the picker at the window's own size. */
  function layout() {
    if (!ctx.mainWindow) return;
    const [width, height] = ctx.mainWindow.getContentSize();
    const active = ctx.liveView(ctx.activeView());
    if (active) active.setBounds({ x: 0, y: 0, width, height });
    const picker = ctx.pickerView;
    if (ctx.pickerOpen && picker && ctx.liveView(picker)) {
      // Cover the whole window with a transparent overlay so clicking anywhere
      // outside the floating panel dismisses it, and desktop windows keep their
      // true viewport width instead of tripping phone breakpoints.
      picker.setBounds({ x: 0, y: 0, width, height });
      const bounds = ctx.pickerBounds(width, height);
      picker.webContents.send(CHANNELS.spacesLayout, bounds);
    }
  }

  /**
   * @param {number} width
   * @param {number} height
   */
  function shellPickerBounds(width, height) {
    return pickerBounds(width, height, {
      anchor: ctx.pickerAnchor,
      pickerWidth: ctx.PICKER_WIDTH,
      pickerHeight: ctx.PICKER_HEIGHT,
      margin: ctx.PICKER_MARGIN,
      gap: ctx.PICKER_GAP,
    });
  }

  function refreshPicker() {
    if (!ctx.pickerView || ctx.pickerView.webContents.isDestroyed()) return;
    ctx.pickerView.webContents.send(CHANNELS.spacesChanged);
  }

  /** The controller for one Space key, created when the shell first needs it.
   * @param {{ x: number, y: number, height?: number } | null} anchor
   * @param {unknown} [locale]
   */
  async function openPicker(anchor, locale = null) {
    if (!ctx.mainWindow) return;
    const savedLocale = validLocale(ctx.model?.locale);
    const safeLocale = validLocale(locale);
    if (savedLocale === null && safeLocale !== null) {
      setPickerLocale(safeLocale);
    }
    const effectivePickerLocale = savedLocale ?? safeLocale ?? ctx.pickerLocale;
    const existingPicker = ctx.pickerView;
    const picker = existingPicker ?? ctx.createView(ctx.SPACES_URL);
    if (!existingPicker) {
      ctx.pickerView = picker;
      // The panel floats over the Space's page; everything around it is transparent.
      picker.setBackgroundColor("#00000000");
      picker.webContents.on("did-finish-load", () => {
        ctx.refreshPicker();
        if (ctx.pickerOpen && ctx.mainWindow && ctx.liveView(picker)) {
          const [width, height] = ctx.mainWindow.getContentSize();
          picker.webContents.send(CHANNELS.spacesLayout, ctx.pickerBounds(width, height));
        }
      });
    }
    ctx.pickerAnchor = anchor ?? null;
    ctx.pickerOpen = true;
    ctx.pickerGeneration += 1;
    const [width, height] = ctx.mainWindow.getContentSize();
    const bounds = ctx.pickerBounds(width, height);
    const base = ctx.activeView() ?? ctx.launcherView;
    if (base) ctx.attach(base);
    else ctx.mainWindow.contentView.addChildView(picker);
    await picker.webContents.loadURL(pickerPageUrl(bounds, effectivePickerLocale, ctx.SPACES_URL));
    if (!ctx.pickerOpen || !ctx.liveView(picker)) return;
    ctx.layout();
    picker.webContents.focus();
  }

  /**
   * Records the language the picker was opened with when the User follows
   * the system language. `null` clears the remembered fallback.
   * @param {unknown} locale
   * @returns {"en-US" | "zh-CN" | null}
   */
  function setPickerLocale(locale) {
    ctx.pickerLocale = validLocale(locale);
    return ctx.pickerLocale;
  }

  function closePicker() {
    if (!ctx.pickerOpen) return;
    ctx.pickerOpen = false;
    ctx.pickerGeneration += 1;
    ctx.pickerAnchor = null;
    ctx.removeView(ctx.pickerView);
    const active = ctx.activeView();
    if (active) {
      active.webContents.focus();
      return;
    }
    const next = selection.nextAfterRemoval(ctx.model);
    if (next)
      void ctx.showSpace(next).catch(async (error) => {
        if (
          next === selection.LOCAL_KEY &&
          (error?.spaceRefused === true || ctx.localSpaceRecovery?.spaceRefused === true)
        ) {
          ctx.showMainWindow();
          await ctx.showLocalRecovery();
        } else {
          ctx.logLoadError("cannot open that Space", next, error);
        }
      });
    else void ctx.showLauncher();
  }

  return {
    closePicker,
    layout,
    openPicker,
    refreshPicker,
    setPickerLocale,
    shellPickerBounds,
  };
}

module.exports = { createWindowPicker };
