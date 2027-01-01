// The device-local desktop power switches. Both tiers are local choices: the
// trusted launcher may change them, while a Space page or phone only reads the
// resulting state in Settings → Computers.
import { createSignal, onSettled, Show } from "solid-js";
import type { DesktopPowerPatch, DesktopPowerView, LauncherBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import SwitchRow from "@/shared/ui/SwitchRow";

interface DesktopPowerSectionProps {
  launcher: LauncherBridge;
}

export default function DesktopPowerSection(props: DesktopPowerSectionProps) {
  const [view, setView] = createSignal<DesktopPowerView | null>(null);
  const [busy, setBusy] = createSignal(false);

  onSettled(() => {
    let live = true;
    const stop = props.launcher.onDesktopPowerChanged?.((next) => setView(next));
    void props.launcher
      .desktopPower?.()
      .then((next) => {
        if (live) setView(next);
      })
      .catch(() => {
        // Keep the quiet default until the shell can answer.
      });
    return () => {
      live = false;
      stop?.();
    };
  });

  async function save(patch: DesktopPowerPatch) {
    if (busy() || !props.launcher.setDesktopPower) return;
    setBusy(true);
    try {
      const result = await props.launcher.setDesktopPower(patch);
      if (result.ok) {
        setView(result.view);
      } else {
        const current = await props.launcher.desktopPower?.();
        if (current) setView(current);
      }
    } catch {
      // A refused save keeps the saved switch; read it again so the row agrees.
      try {
        const current = await props.launcher.desktopPower?.();
        if (current) setView(current);
      } catch {}
    } finally {
      setBusy(false);
    }
  }

  return (
    <Show when={view()}>
      {(state) => (
        <section class="desktop__power" aria-labelledby="desktop-power-title">
          <h3 class="desktop__power-title" id="desktop-power-title">
            {t("desktop.local.title")}
          </h3>
          <SwitchRow
            name="desktop_power_keep_awake"
            label={t("desktop.power.keepAwake")}
            note={t("desktop.power.keepAwakeNote")}
            checked={state().keepAwake}
            status=""
            disabled={busy()}
            onChange={(checked) => void save({ keepAwake: checked })}
          />
          <SwitchRow
            name="desktop_power_prevent_auto_lock"
            label={t("desktop.power.preventAutoLock")}
            note={t("desktop.power.preventAutoLockNote")}
            checked={state().preventAutoLock}
            status={state().batteryPaused ? t("desktop.power.batteryPaused") : ""}
            showStatus={state().batteryPaused}
            disabled={busy()}
            onChange={(checked) => void save({ preventAutoLock: checked })}
          />
        </section>
      )}
    </Show>
  );
}
