// Shown once on the first workspace render when Neha Desktop opens a Hosted
// Space that this machine has not paired with yet. Reads only the shell's own
// local pairing table (`localComputerId`), issuing zero Space RPCs on boot.
// Pairing still requires explicit confirmation through the native dialog.
import { createEffect, createSignal, Show, untrack } from "solid-js";
import type { Commands } from "@/shared/api";
import { localSpacePage, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";

const DISMISS_KEY = "neha.thisComputerHint.dismissed";

function readDismissed(): boolean {
  try {
    return window.localStorage.getItem(DISMISS_KEY) === "1";
  } catch {
    return false;
  }
}

function writeDismissed(): void {
  try {
    window.localStorage.setItem(DISMISS_KEY, "1");
  } catch {
    // Restricted storage keeps the dismissal for this visit only.
  }
}

export interface ThisComputerBannerProps {
  workspaceReady: boolean;
  accountId: string | null;
  commands: Commands;
  spaceName: string | null;
  onConnected: () => void;
}

export default function ThisComputerBanner(props: ThisComputerBannerProps) {
  const [dismissed, setDismissed] = createSignal(readDismissed());
  // Only settled `null` from `localComputerId` reveals the banner; an unsettled
  // read or any paired id keeps the banner quiet.
  const [unpaired, setUnpaired] = createSignal(false);
  const [connecting, setConnecting] = createSignal(false);
  const [connected, setConnected] = createSignal(false);
  const [failed, setFailed] = createSignal(false);

  const eligibleBridge = () => {
    const bridge = spacePageBridge();
    if (!bridge || localSpacePage()) return null;
    if (typeof bridge.pairLocalComputer !== "function") return null;
    if (typeof bridge.localComputerId !== "function") return null;
    return bridge;
  };

  let idRead = 0;
  async function checkPairingState() {
    const bridge = eligibleBridge();
    const canCheck = untrack(
      () => props.workspaceReady && props.accountId !== null && !dismissed(),
    );
    if (!bridge || !canCheck) {
      setUnpaired(false);
      return;
    }
    const read = ++idRead;
    try {
      const id = await bridge.localComputerId?.();
      if (read !== idRead) return;
      const known = typeof id === "string" && id !== "" ? id : null;
      if (known !== null) {
        if (!untrack(connected) && !untrack(connecting) && !untrack(failed)) setUnpaired(false);
      } else {
        setUnpaired(true);
      }
    } catch {
      if (read === idRead && !untrack(connected) && !untrack(connecting) && !untrack(failed)) {
        setUnpaired(false);
      }
    }
  }

  createEffect(
    () => [props.workspaceReady, props.accountId, dismissed()] as const,
    ([ready, accountId, isDismissed]) => {
      if (!ready || accountId === null || isDismissed) {
        ++idRead;
        setUnpaired(false);
        if (!ready || accountId === null) {
          setConnecting(false);
          setConnected(false);
          setFailed(false);
        }
        return;
      }
      void checkPairingState();
    },
  );

  // If this machine is paired from Settings or the native menu while the banner
  // is on screen, hide the banner rather than offering to pair it again.
  createEffect(
    () => unpaired() && !connected() && !connecting() && !failed(),
    (watching) => {
      if (!watching) return;
      const refresh = () => {
        void checkPairingState();
      };
      window.addEventListener("neha-computers-changed", refresh);
      return () => window.removeEventListener("neha-computers-changed", refresh);
    },
  );

  createEffect(
    () => eligibleBridge()?.onLocalComputerState,
    (subscribe) => {
      if (!subscribe) return;
      return subscribe((state) => {
        if (state.phase === "connected" && (untrack(connecting) || untrack(failed))) {
          setConnecting(false);
          setFailed(false);
          setConnected(true);
          props.onConnected();
          return;
        }
        if (!untrack(connecting)) return;
        if (state.phase === "paired") {
          // Pairing succeeded; daemon startup is still in flight, so refresh
          // the list now but wait for `connected` (or `failed`) before ending
          // the connecting state.
          props.onConnected();
        } else if (state.phase === "cancelled") {
          setConnecting(false);
          setFailed(false);
        } else {
          setConnecting(false);
          setFailed(true);
        }
      });
    },
  );

  async function addThisComputer() {
    const bridge = eligibleBridge();
    const pair = bridge?.pairLocalComputer;
    if (!pair || connecting() || connected()) return;
    const read = idRead;
    setFailed(false);
    setConnecting(true);
    try {
      const result = await pair();
      if (read !== idRead) return;
      if (result.cancelled) {
        setConnecting(false);
        return;
      }
      if (!result.ok || typeof result.code !== "string" || result.code === "") {
        setFailed(true);
        setConnecting(false);
        return;
      }
      // Match CLI and Space defaults: let the server grant the owner's Primary
      // Bot under the default ask_first execution policy.
      await props.commands.command("computer_add", { code: result.code });
    } catch {
      if (read !== idRead) return;
      setFailed(true);
      setConnecting(false);
    }
  }

  function dismiss() {
    ++idRead;
    writeDismissed();
    setDismissed(true);
    setUnpaired(false);
    setConnected(false);
  }

  const visible = () => !dismissed() && (unpaired() || connected());
  const headline = () =>
    connected()
      ? t("settings.computers.connect.done")
      : props.spaceName
        ? t("thisComputer.banner.titleSpace", { space: props.spaceName })
        : t("thisComputer.banner.title");

  return (
    <Show when={visible()}>
      <div class="connect-hint" role="status">
        <p class="connect-hint__text">{headline()}</p>
        <Show when={!connected()}>
          <p class="connect-hint__hint">{t("thisComputer.banner.hint")}</p>
        </Show>
        <IconButton
          icon="x"
          size="xs"
          class="connect-hint__dismiss"
          label={t("thisComputer.banner.dismiss")}
          onClick={dismiss}
        />
        <Show when={!connected()}>
          <div class="connect-hint__actions">
            <Button
              variant="primary"
              size="sm"
              disabled={connecting()}
              onClick={() => void addThisComputer()}
            >
              {connecting()
                ? t("settings.computers.connect.working")
                : t("thisComputer.banner.action")}
            </Button>
            <Show when={connecting()}>
              <span class="field__hint" role="status">
                {t("settings.computers.connect.confirming")}
              </span>
            </Show>
            <Show when={failed()}>
              <span class="field__error" role="alert">
                {t("settings.computers.connect.failed")}
              </span>
            </Show>
          </div>
        </Show>
      </div>
    </Show>
  );
}
