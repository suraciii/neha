// The desktop shell's companion settings, read once per Settings lifetime so
// the Labs page, the Preferences companion group, and the navigation's
// Desktop companion Lab all see one source of truth.
import { createSignal, createTrackedEffect } from "solid-js";
import {
  type CompanionSettings,
  type CompanionSettingsPatch,
  type CompanionSettingsSave,
  type SpacePageBridge,
  spacePageBridge,
} from "@/shared/desktop";

export interface CompanionSettingsController {
  /** Whether this window is the desktop shell's own Space view. */
  desktop: () => boolean;
  settings: () => CompanionSettings | null;
  /** Whether the initial companion read has settled (or cannot run here). */
  ready: () => boolean;
  busy: () => boolean;
  save: (patch: CompanionSettingsPatch) => Promise<CompanionSettingsSave>;
}

function desktopShell(): boolean {
  return typeof window !== "undefined" && typeof window.nehaDesktop?.getPreferences === "function";
}

type CompanionBridge = SpacePageBridge & {
  getCompanionSettings: NonNullable<SpacePageBridge["getCompanionSettings"]>;
};

function companionBridge(): CompanionBridge | null {
  if (!desktopShell()) return null;
  const bridge = spacePageBridge();
  return bridge && typeof bridge.getCompanionSettings === "function"
    ? (bridge as CompanionBridge)
    : null;
}

export function createCompanionSettingsController(): CompanionSettingsController {
  const [settings, setSettings] = createSignal<CompanionSettings | null>(null);
  const [ready, setReady] = createSignal(companionBridge() === null);
  const [busy, setBusy] = createSignal(false);

  createTrackedEffect(() => {
    const bridge = companionBridge();
    if (!bridge) return;
    let active = true;
    void bridge
      .getCompanionSettings()
      .then((next) => {
        if (active && next) setSettings(next);
      })
      .catch(() => {})
      .finally(() => {
        if (active) setReady(true);
      });
    const stop = bridge.onCompanionSettingsChanged?.((next) => {
      if (active) setSettings(next);
    });
    return () => {
      active = false;
      stop?.();
    };
  });

  async function save(patch: CompanionSettingsPatch): Promise<CompanionSettingsSave> {
    const bridge = companionBridge();
    if (!bridge || typeof bridge.setCompanionSettings !== "function" || busy()) {
      return { ok: false };
    }
    const previous = settings();
    if (previous) {
      const optimistic = { ...previous };
      if (typeof patch.orbVisible === "boolean") optimistic.orbVisible = patch.orbVisible;
      setSettings(optimistic);
    }
    setBusy(true);
    try {
      const result = await bridge.setCompanionSettings(patch);
      if (result?.settings) {
        setSettings(result.settings);
      } else if (!result?.ok && previous) {
        setSettings(previous);
      }
      return result ?? { ok: false };
    } catch {
      if (previous) setSettings(previous);
      return { ok: false };
    } finally {
      setBusy(false);
    }
  }

  return {
    desktop: desktopShell,
    settings,
    ready,
    busy,
    save,
  };
}
