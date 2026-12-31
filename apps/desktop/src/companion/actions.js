// Action dispatch for the desktop companion bar, floating orb, and Point & Chat
// picker. Grouped into focused handler tables so each action family stays small
// and self-contained while preserving the exact `handleCompanionAction` surface.

const { sanitizeContextChips } = require("../point-and-chat");
const {
  BAR_MAX_HEIGHT,
  BAR_MIN_HEIGHT,
  BAR_SUBMITTING_TIMEOUT_MS,
  EXTERNAL_LINK_CONTROL_CHARACTERS,
  MAX_DICTATION_AUDIO_BYTES,
  MAX_EXTERNAL_LINK_LENGTH,
  MAX_MESSAGE_CHARS,
  ORB_BLUR_GUARD_MS,
  ORB_WINDOW_SIZE,
  clampOrbPosition,
  computeBarBounds,
  isLoopbackHostname,
  normalizeDictationMimeType,
  sanitizeAttachment,
} = require("./policies");

/** @param {unknown} rawId */
function boundedId(rawId) {
  if (typeof rawId !== "string") return "";
  const trimmed = rawId.trim();
  return trimmed.length > 0 && trimmed.length <= 128 ? trimmed : "";
}

/**
 * Computes the next drag candidate position and display anchor for a draggable
 * companion window (bar or orb).
 * @param {{ x: number, y: number }} current
 * @param {{ offsetX: number, offsetY: number } | null} grab
 * @param {Record<string, unknown>} action
 * @param {import("electron").Screen | undefined} screen
 */
function resolveDragTarget(current, grab, action, screen) {
  if (grab && screen && typeof screen.getCursorScreenPoint === "function") {
    const cursor = screen.getCursorScreenPoint();
    return {
      candidate: { x: cursor.x - grab.offsetX, y: cursor.y - grab.offsetY },
      displayAnchor: cursor,
    };
  }
  const dx = typeof action.dx === "number" && Number.isFinite(action.dx) ? action.dx : 0;
  const dy = typeof action.dy === "number" && Number.isFinite(action.dy) ? action.dy : 0;
  const candidate = { x: current.x + dx, y: current.y + dy };
  return { candidate, displayAnchor: candidate };
}

/**
 * @typedef {{
 *   ctx: import("../shell-context").ShellContext,
 *   electron: import("../shell-context").ShellElectron,
 *   lib: import("../shell-context").ShellLib,
 *   picker: ReturnType<typeof import("../point-and-chat").createPointAndChatController>,
 *   snapshots: Map<string, ReturnType<typeof import("./policies").sanitizeCompanionSnapshot>>,
 *   ui: {
 *     readonly barWindow: import("electron").BrowserWindow | null,
 *     readonly orbWindow: import("electron").BrowserWindow | null,
 *     barDrafting: boolean,
 *     barDictating: boolean,
 *     barPinned: boolean,
 *     barHeight: number,
 *     preferredBarPosition: { x: number, y: number } | null,
 *     barDragGrab: { offsetX: number, offsetY: number } | null,
 *     barDragMoved: boolean,
 *     orbDragGrab: { offsetX: number, offsetY: number } | null,
 *     dismissedReplyRequestId: string | null,
 *     readonly lastBlurDismissAt: number,
 *     barSubmitting: { spaceKey: string, requestId: string, priorReplyRequestId: string | null, timer: ReturnType<typeof setTimeout> | null } | null,
 *   },
 *   actions: {
 *     activeSpaceKey: () => string | null,
 *     activeVoiceCallState: () => { active: boolean, spaceKey: string | null, spaceLabel: string, botId: string | null, botName: string | null, phase: string, muted: boolean },
 *     broadcastCompanionState: () => void,
 *     clearActiveSnapshotEphemera: (options?: { clearHistory?: boolean }) => void,
 *     clearBarSubmitting: () => boolean,
 *     closeCompanionBar: (options?: Record<string, unknown>) => void,
 *     companionStateView: () => Record<string, any>,
 *     dispatchToActiveSpace: (command: Record<string, unknown>) => boolean,
 *     dispatchToSpace: (spaceKey: string, command: Record<string, unknown>) => boolean,
 *     displayWorkAreaFor: (point: { x: number, y: number }) => { x: number, y: number, width: number, height: number },
 *     focusBarWindow: () => void,
 *     hasActiveContextOrWork: () => boolean,
 *     isEnabled: () => boolean,
 *     openCompanionBar: (options?: { startPicker?: boolean }) => void,
 *     openOrbContextMenu: () => void,
 *     setBarDodging: (active: boolean) => void,
 *     setCompanionSettings: (patch: unknown) => Record<string, unknown>,
 *     startVoiceInActiveSpace: (botId: string) => boolean,
 *     syncTrayVoiceCall: () => void,
 *   },
 * }} CompanionActionDeps
 */

/**
 * @param {CompanionActionDeps} deps
 */
function createCompanionActionHandler({ ctx, electron, lib, picker, snapshots, ui, actions }) {
  const { screen, shell } = electron;
  const { selection, URL } = lib;

  /**
   * Actions allowed even when the companion surface is disabled (teardown,
   * blur/draft bookkeeping, and live voice-call controls).
   * @type {Record<string, (action: Record<string, unknown>) => Record<string, unknown> | Promise<Record<string, unknown>>>}
   */
  const preEnabledHandlers = {
    closeBar() {
      actions.closeCompanionBar();
      return { ok: true };
    },
    setBarDrafting(action) {
      const visible = Boolean(
        ui.barWindow && !ui.barWindow.isDestroyed?.() && ui.barWindow.isVisible?.(),
      );
      const next = action.active === true && visible;
      if (ui.barDrafting !== next) {
        ui.barDrafting = next;
        actions.broadcastCompanionState();
      }
      return { ok: true };
    },
    setBarDictating(action) {
      const visible = Boolean(
        ui.barWindow && !ui.barWindow.isDestroyed?.() && ui.barWindow.isVisible?.(),
      );
      const next = action.active === true && visible;
      if (ui.barDictating !== next) {
        ui.barDictating = next;
        actions.broadcastCompanionState();
      }
      return { ok: true };
    },
    pickerStop(action) {
      actions.setBarDodging(false);
      picker.stop({ keepContexts: action.keepContexts === true });
      return { ok: true };
    },
    pickerCancel(action) {
      actions.setBarDodging(false);
      picker.stop({ keepContexts: true });
      if (action.closeIfEmpty === true && !ui.barPinned && !actions.hasActiveContextOrWork()) {
        actions.closeCompanionBar();
      } else {
        actions.focusBarWindow();
      }
      return { ok: true };
    },
    setPickerDragging(action) {
      actions.setBarDodging(action.active === true && picker.isActive());
      return { ok: true };
    },
    // Hanging up a live call is always allowed: a call can start from the
    // main Chat even while the experimental companion surface is off.
    stopVoice() {
      const call = actions.activeVoiceCallState();
      const sent =
        call.active && call.spaceKey
          ? actions.dispatchToSpace(call.spaceKey, { type: "stopVoice" })
          : false;
      if (!sent) actions.dispatchToActiveSpace({ type: "stopVoice" });
      actions.syncTrayVoiceCall();
      return { ok: true };
    },
    setVoiceMuted(action) {
      if (typeof action.muted !== "boolean") return { ok: false };
      const call = actions.activeVoiceCallState();
      if (!call.active || !call.spaceKey) return { ok: false };
      const sent = actions.dispatchToSpace(call.spaceKey, {
        type: "setVoiceMuted",
        muted: action.muted,
      });
      return sent ? { ok: true, muted: action.muted } : { ok: false };
    },
  };

  /**
   * @param {Record<string, unknown>} action
   * @param {boolean} snap
   */
  function moveOrbPosition(action, snap) {
    const orbWindow = ui.orbWindow;
    if (!orbWindow || orbWindow.isDestroyed()) return { ok: false };
    const current = orbWindow.getBounds();
    const { candidate, displayAnchor } = resolveDragTarget(current, ui.orbDragGrab, action, screen);
    const workArea = actions.displayWorkAreaFor(displayAnchor);
    const clamped = clampOrbPosition(candidate, workArea, {
      size: ORB_WINDOW_SIZE,
      snap,
    });
    orbWindow.setBounds({
      x: clamped.x,
      y: clamped.y,
      width: ORB_WINDOW_SIZE,
      height: ORB_WINDOW_SIZE,
    });
    if (snap) {
      ui.orbDragGrab = null;
      ctx.writeModel(selection.setCompanion(ctx.model, { orbPosition: clamped }));
    }
    return { ok: true, position: clamped };
  }

  /** @type {Record<string, (action: Record<string, unknown>) => Record<string, unknown> | Promise<Record<string, unknown>>>} */
  const windowHandlers = {
    openBar(action) {
      actions.openCompanionBar({ startPicker: action.startPicker === true });
      return { ok: true };
    },
    toggleBarFromOrb() {
      ui.orbDragGrab = null;
      const barWindow = ui.barWindow;
      if (barWindow && !barWindow.isDestroyed() && barWindow.isVisible()) {
        const focused = typeof barWindow.isFocused === "function" ? barWindow.isFocused() : true;
        if (!focused) {
          actions.focusBarWindow();
          return { ok: true };
        }
        if (!ui.barPinned && !picker.isActive() && !actions.hasActiveContextOrWork()) {
          actions.closeCompanionBar();
        } else {
          actions.focusBarWindow();
        }
        return { ok: true };
      }
      if (Date.now() - ui.lastBlurDismissAt < ORB_BLUR_GUARD_MS) {
        return { ok: true };
      }
      actions.openCompanionBar({ startPicker: false });
      return { ok: true };
    },
    setBarPinned(action) {
      const next = action.pinned === true;
      if (ui.barPinned !== next) {
        ui.barPinned = next;
        actions.broadcastCompanionState();
      }
      return { ok: true, pinned: ui.barPinned };
    },
    startBarDrag() {
      const barWindow = ui.barWindow;
      if (!barWindow || barWindow.isDestroyed()) return { ok: false };
      ui.barDragMoved = false;
      const current = barWindow.getBounds();
      if (screen && typeof screen.getCursorScreenPoint === "function") {
        const cursor = screen.getCursorScreenPoint();
        ui.barDragGrab = { offsetX: cursor.x - current.x, offsetY: cursor.y - current.y };
      } else {
        ui.barDragGrab = null;
      }
      return { ok: true };
    },
    moveBar(action) {
      const barWindow = ui.barWindow;
      if (!barWindow || barWindow.isDestroyed()) return { ok: false };
      const current = barWindow.getBounds();
      const { candidate, displayAnchor } = resolveDragTarget(
        current,
        ui.barDragGrab,
        action,
        screen,
      );
      const workArea = actions.displayWorkAreaFor(displayAnchor);
      const nextBounds = computeBarBounds({
        workArea,
        barWidth: current.width,
        barHeight: current.height,
        preferred: candidate,
      });
      if (nextBounds.x !== current.x || nextBounds.y !== current.y) {
        ui.barDragMoved = true;
      }
      ui.preferredBarPosition = { x: nextBounds.x, y: nextBounds.y };
      barWindow.setBounds(nextBounds);
      return { ok: true, position: ui.preferredBarPosition };
    },
    endBarDrag() {
      const moved = ui.barDragMoved;
      ui.barDragGrab = null;
      ui.barDragMoved = false;
      if (moved && ui.preferredBarPosition !== null) {
        ctx.writeModel(selection.setCompanion(ctx.model, { barPosition: ui.preferredBarPosition }));
      }
      return { ok: true };
    },
    resetBarPosition() {
      ui.barDragGrab = null;
      ui.barDragMoved = false;
      ui.preferredBarPosition = null;
      ctx.writeModel(selection.setCompanion(ctx.model, { barPosition: null }));
      const barWindow = ui.barWindow;
      if (barWindow && !barWindow.isDestroyed()) {
        const current = barWindow.getBounds();
        const workArea = actions.displayWorkAreaFor(current);
        const nextBounds = computeBarBounds({
          workArea,
          barWidth: current.width,
          barHeight: ui.barHeight,
          preferred: null,
        });
        barWindow.setBounds(nextBounds);
      }
      return { ok: true };
    },
    openOrbMenu() {
      actions.openOrbContextMenu();
      return { ok: true };
    },
    startOrbDrag() {
      const orbWindow = ui.orbWindow;
      if (!orbWindow || orbWindow.isDestroyed()) return { ok: false };
      const current = orbWindow.getBounds();
      if (screen && typeof screen.getCursorScreenPoint === "function") {
        const cursor = screen.getCursorScreenPoint();
        ui.orbDragGrab = { offsetX: cursor.x - current.x, offsetY: cursor.y - current.y };
      } else {
        ui.orbDragGrab = null;
      }
      return { ok: true };
    },
    moveOrb(action) {
      return moveOrbPosition(action, false);
    },
    saveOrbPosition(action) {
      return moveOrbPosition(action, true);
    },
    hideOrb() {
      return actions.setCompanionSettings({ orbVisible: false });
    },
    resizeBar(action) {
      const nextHeight =
        typeof action.height === "number" && Number.isFinite(action.height)
          ? Math.max(BAR_MIN_HEIGHT, Math.min(BAR_MAX_HEIGHT, Math.round(action.height)))
          : BAR_MIN_HEIGHT;
      ui.barHeight = nextHeight;
      const barWindow = ui.barWindow;
      if (barWindow && !barWindow.isDestroyed()) {
        const current = barWindow.getBounds();
        const workArea = actions.displayWorkAreaFor(ui.preferredBarPosition ?? current);
        const nextBounds = computeBarBounds({
          workArea,
          barWidth: current.width,
          barHeight: ui.barHeight,
          preferred: ui.preferredBarPosition,
        });
        if (
          nextBounds.x !== current.x ||
          nextBounds.y !== current.y ||
          nextBounds.width !== current.width ||
          nextBounds.height !== current.height
        ) {
          barWindow.setBounds(nextBounds);
        }
      }
      return { ok: true };
    },
  };

  /** @type {Record<string, (action: Record<string, unknown>) => Record<string, unknown> | Promise<Record<string, unknown>>>} */
  const pickerHandlers = {
    pickerStart() {
      picker.start();
      return { ok: true };
    },
    pickerToggle() {
      actions.setBarDodging(false);
      if (picker.isActive()) {
        picker.stop({ keepContexts: true });
      } else {
        picker.start();
      }
      return { ok: true };
    },
    pickerHover(action) {
      if (typeof action.x === "number" && typeof action.y === "number") {
        picker.hover({ x: action.x, y: action.y });
        return { ok: true };
      }
      return { ok: false };
    },
    pickerStep(action) {
      const delta =
        typeof action.delta === "number" && Number.isFinite(action.delta) ? action.delta : 0;
      const point =
        typeof action.x === "number" && typeof action.y === "number"
          ? { x: action.x, y: action.y }
          : null;
      return picker.stepLevel(delta, point);
    },
    pickerSelect(action) {
      actions.setBarDodging(false);
      const keepOpen = action.keepOpen === true;
      const point =
        typeof action.x === "number" && typeof action.y === "number"
          ? { x: action.x, y: action.y }
          : null;
      return picker.selectAt(point ?? { x: NaN, y: NaN }).then((res) => {
        if (res?.ok && !keepOpen) {
          picker.stop({ keepContexts: true });
        }
        actions.focusBarWindow();
        return res;
      });
    },
    pickerSelectRect(action) {
      actions.setBarDodging(false);
      const keepOpen = action.keepOpen === true;
      return picker.selectRect(/** @type {any} */ (action.bounds)).then((res) => {
        if (res?.ok && !keepOpen) {
          picker.stop({ keepContexts: true });
        }
        actions.focusBarWindow();
        return res;
      });
    },
    pickerRemoveContext(action) {
      const id = boundedId(action.id);
      if (!id) return { ok: false };
      return picker.removeContext(id);
    },
    pickerOpenSettings(action) {
      const kind =
        action.kind === "accessibility" || action.kind === "screenRecording" ? action.kind : null;
      if (!kind) return { ok: false };
      return picker.openPermissionSettings(kind);
    },
  };

  /** @type {Record<string, (action: Record<string, unknown>) => Record<string, unknown> | Promise<Record<string, unknown>>>} */
  const interactionHandlers = {
    openExternal(action) {
      if (typeof action.url !== "string") return { ok: false };
      if (
        action.url.length > MAX_EXTERNAL_LINK_LENGTH ||
        EXTERNAL_LINK_CONTROL_CHARACTERS.test(action.url)
      ) {
        return { ok: false };
      }
      const rawUrl = action.url.trim();
      if (rawUrl === "") return { ok: false };
      let parsed;
      try {
        parsed = new URL(rawUrl);
      } catch {
        return { ok: false };
      }
      if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return { ok: false };
      const allowed =
        typeof ctx.isAllowedExternalLink === "function"
          ? ctx.isAllowedExternalLink(rawUrl) === true
          : parsed.username === "" &&
            parsed.password === "" &&
            (parsed.protocol === "https:"
              ? parsed.hostname !== ""
              : isLoopbackHostname(parsed.hostname));
      if (!allowed) return { ok: false };
      if (typeof shell?.openExternal !== "function") return { ok: false };
      void shell.openExternal(parsed.toString()).catch(() => {});
      return { ok: true };
    },
    selectBot(action) {
      const botId = boundedId(action.botId);
      const key = actions.activeSpaceKey();
      if (!botId || !key) return { ok: false };
      ctx.writeModel(selection.setCompanionLastBot(ctx.model, key, botId));
      actions.broadcastCompanionState();
      return { ok: true };
    },
    sendMessage(action) {
      const text = typeof action.text === "string" ? action.text.slice(0, MAX_MESSAGE_CHARS) : "";
      const attachment = sanitizeAttachment(action.attachment);
      const contexts = Array.isArray(action.contexts)
        ? sanitizeContextChips(action.contexts)
        : picker.stateView().contexts;
      if (text.trim() === "" && !attachment && contexts.length === 0) return { ok: false };
      const state = actions.companionStateView();
      const botId = boundedId(action.botId) || state.activeBotId;
      if (!botId) return { ok: false };
      if (state.activeSpaceKey) {
        ctx.writeModel(selection.setCompanionLastBot(ctx.model, state.activeSpaceKey, botId));
      }
      const requestId =
        typeof action.requestId === "string" && action.requestId.length <= 128
          ? action.requestId
          : `cmp-${Date.now()}`;
      const ok = actions.dispatchToActiveSpace({
        type: "send",
        botId,
        text,
        attachment,
        contexts,
        requestId,
      });
      if (ok) {
        actions.setBarDodging(false);
        ui.barDrafting = false;
        ui.dismissedReplyRequestId = null;
        actions.clearBarSubmitting();
        const submittingSpaceKey = state.activeSpaceKey;
        if (submittingSpaceKey) {
          const priorReplyRequestId = snapshots.get(submittingSpaceKey)?.reply?.requestId ?? null;
          const timer = setTimeout(() => {
            if (ui.barSubmitting?.requestId === requestId) {
              actions.clearBarSubmitting();
              actions.broadcastCompanionState();
            }
          }, BAR_SUBMITTING_TIMEOUT_MS);
          timer?.unref?.();
          ui.barSubmitting = {
            spaceKey: submittingSpaceKey,
            requestId,
            priorReplyRequestId,
            timer,
          };
        }
        picker.stop({ keepContexts: false });
      }
      actions.broadcastCompanionState();
      return { ok, requestId };
    },
    stopReply(action) {
      const requestId = boundedId(action.requestId) || null;
      const cleared = actions.clearBarSubmitting();
      const ok = actions.dispatchToActiveSpace({
        type: "stopRun",
        ...(requestId ? { requestId } : {}),
      });
      if (cleared) actions.broadcastCompanionState();
      return { ok };
    },
    transcribeDictation(action) {
      const requestId = boundedId(action.requestId);
      const mimeType = normalizeDictationMimeType(action.mimeType);
      const audioBase64 = typeof action.audioBase64 === "string" ? action.audioBase64 : "";
      const durationMs =
        typeof action.durationMs === "number" &&
        Number.isFinite(action.durationMs) &&
        action.durationMs >= 0
          ? Math.min(3_600_000, Math.round(action.durationMs))
          : 0;
      const approxBytes = Math.floor((audioBase64.length * 3) / 4);
      if (
        !requestId ||
        !mimeType ||
        audioBase64.length === 0 ||
        approxBytes > MAX_DICTATION_AUDIO_BYTES
      ) {
        return { ok: false };
      }
      const state = actions.companionStateView();
      const botId = boundedId(action.botId) || state.activeBotId || "";
      const ok = actions.dispatchToActiveSpace({
        type: "transcribeDictation",
        requestId,
        botId,
        audioBase64,
        mimeType,
        durationMs,
      });
      return { ok, requestId };
    },
    cancelDictation(action) {
      const requestId = boundedId(action.requestId) || undefined;
      ui.barDictating = false;
      actions.clearActiveSnapshotEphemera({ clearHistory: false });
      actions.dispatchToActiveSpace({
        type: "cancelDictation",
        ...(requestId ? { requestId } : {}),
      });
      actions.broadcastCompanionState();
      return { ok: true };
    },
    openChat(action) {
      const botId = boundedId(action.botId);
      const chatId = boundedId(action.chatId) || null;
      const messageId = boundedId(action.messageId) || null;
      actions.closeCompanionBar();
      ctx.showMainWindow();
      actions.dispatchToActiveSpace({ type: "openChat", botId, chatId, messageId });
      return { ok: true };
    },
    startVoice(action) {
      const state = actions.companionStateView();
      const botId = boundedId(action.botId) || state.activeBotId;
      if (!botId) return { ok: false };
      const sent = actions.startVoiceInActiveSpace(botId);
      if (!sent) {
        // Keep the Bar open; without a live Space view Neha is the only place
        // the User can see why the call did not start.
        ctx.showMainWindow();
        return { ok: false };
      }
      return { ok: true };
    },
    startDictation(action) {
      const state = actions.companionStateView();
      const botId = boundedId(action.botId) || state.activeBotId;
      if (!botId) return { ok: false };
      actions.closeCompanionBar();
      ctx.showMainWindow();
      actions.dispatchToActiveSpace({ type: "startDictation", botId });
      return { ok: true };
    },
    openMain() {
      actions.closeCompanionBar();
      ctx.showMainWindow();
      return { ok: true };
    },
    openSettings() {
      actions.closeCompanionBar();
      ctx.showMainWindow();
      actions.dispatchToActiveSpace({ type: "openSettings" });
      return { ok: true };
    },
    switchSpace(action) {
      const key = typeof action.key === "string" ? action.key : "";
      if (!key) return { ok: false };
      // Only switch to an already-saved Space: a Hosted-only shell must never
      // auto-start a Local Space through companion Space switching.
      const saved =
        key === selection.LOCAL_KEY
          ? ctx.model?.local != null
          : selection.addressOf(ctx.model, key) !== null;
      if (!saved) return { ok: false };
      actions.setBarDodging(false);
      actions.clearBarSubmitting();
      ui.barDictating = false;
      ui.dismissedReplyRequestId = null;
      actions.clearActiveSnapshotEphemera({ clearHistory: true });
      actions.dispatchToActiveSpace({ type: "clearHistory" });
      actions.dispatchToActiveSpace({ type: "cancelDictation" });
      picker.clearContexts();
      void ctx
        .showSpace(key)
        .then(() => actions.broadcastCompanionState())
        .catch(async (error) => {
          if (
            key === selection.LOCAL_KEY &&
            (error?.spaceRefused === true || ctx.localSpaceRecovery?.spaceRefused === true)
          ) {
            ctx.showMainWindow();
            await ctx.showLocalRecovery();
          } else {
            ctx.log("could not switch the companion Space:", error?.message || String(error));
          }
          actions.broadcastCompanionState();
        });
      return { ok: true };
    },
  };

  /** @type {Record<string, (action: Record<string, unknown>) => Record<string, unknown> | Promise<Record<string, unknown>>>} */
  const enabledHandlers = {
    ...windowHandlers,
    ...pickerHandlers,
    ...interactionHandlers,
  };

  /** @param {unknown} rawAction */
  return function handleCompanionAction(rawAction) {
    if (!rawAction || typeof rawAction !== "object") return { ok: false };
    const action = /** @type {Record<string, unknown>} */ (rawAction);
    const type = typeof action.type === "string" ? action.type : "";
    if (!type) return { ok: false };

    if (Object.hasOwn(preEnabledHandlers, type)) {
      return preEnabledHandlers[type](action);
    }
    if (!actions.isEnabled()) {
      return { ok: false };
    }
    if (Object.hasOwn(enabledHandlers, type)) {
      return enabledHandlers[type](action);
    }
    return { ok: false };
  };
}

module.exports = { createCompanionActionHandler };
