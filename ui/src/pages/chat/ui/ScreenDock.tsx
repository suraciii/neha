import { Show } from "solid-js";
import type { VaultEntry } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { VaultFillField } from "@/shared/lib/vault";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";
import type { ScreenCapabilities } from "../model/screen";
import type { ModifierState } from "../model/textInputBridge";
import type { TouchMode } from "../model/trackpad";
import ScreenPopover, { type ScreenPopoverDismiss } from "./ScreenPopover";
import ScreenVaultPicker from "./ScreenVaultPicker";
import {
  ALT_KEY,
  CMD_KEY,
  CTRL_KEY,
  DOWN_KEY,
  ESCAPE_KEY,
  LEFT_KEY,
  RIGHT_KEY,
  TAB_KEY,
  UP_KEY,
} from "./screenSupport";

// Panel buttons that should not steal focus from the hidden field. The toolbar
// rows keep the keyboard on the text bridge for every control they hold.
function keepKeyFocus(event: Event) {
  event.preventDefault();
}

function modifierOf(event: MouseEvent): number | null {
  const target = event.target instanceof Element ? event.target : null;
  const host = target?.closest<HTMLElement>("[data-modifier-keysym]");
  if (!host) return null;
  const keysym = Number(host.dataset.modifierKeysym);
  return Number.isFinite(keysym) ? keysym : null;
}

// The footer under the picture: the desktop tools, the phone's watching zoom
// row, the controlled phone's direct/trackpad toolbar, the extended key row,
// and the Vault/Keys popovers anchored above them. All buttons preserve the
// hidden typing field except the accessory row, which refocuses after a tap.
export default function ScreenDock(props: {
  immersive: boolean;
  expanded: boolean;
  touchActive: boolean;
  showKeys: boolean;
  controlling: boolean;
  controllingText: boolean;
  controllingTouch: boolean;
  showKeyboardButton: boolean;
  vaultAvailable: boolean;
  vaultOpen: boolean;
  vaultAnchor?: HTMLElement | null;
  keysOpen: boolean;
  capabilities: ScreenCapabilities;
  modifiers: ModifierState[];
  touchMode: TouchMode;
  scrollMode: boolean;
  showScrollToggle: boolean;
  atFit: boolean;
  atHundred: boolean;
  atCeiling: boolean;
  zoomPercent: number;
  vaultEntries: readonly VaultEntry[];
  onZoomOut: () => void;
  onZoomIn: () => void;
  onToggleFitHundred: () => void;
  onKeysToggle: () => void;
  onKeysClose: (via: ScreenPopoverDismiss) => void;
  onPaste: (refocus?: boolean) => void;
  onVaultButton: (trigger: HTMLElement) => void;
  onVaultPick: (entry: VaultEntry, field: VaultFillField) => void;
  onVaultClose: (via: ScreenPopoverDismiss) => void;
  onKeyboard: () => void;
  onToggleScroll: () => void;
  onSelectTouchMode: (mode: TouchMode) => void;
  onExpand: () => void;
  onHideKeyboard: () => void;
  onTapKey: (keysym: number, refocus?: boolean) => void;
  onPressModifier: (keysym: number, event: MouseEvent, refocus?: boolean) => void;
  onLockModifier: (keysym: number, refocus?: boolean) => void;
}) {
  let keysTrigger: HTMLButtonElement | undefined;
  const modifierState = (keysym: number) =>
    props.modifiers.find((modifier) => modifier.keysym === keysym);

  function modifierKey(keysym: number, label: () => string, refocus = true) {
    const modifier = () => modifierState(keysym);
    return (
      <Button
        variant="quiet"
        size="sm"
        class={
          modifier()?.locked === true
            ? "screen__key screen__key--on screen__key--locked"
            : modifier() !== undefined
              ? "screen__key screen__key--on"
              : "screen__key"
        }
        ariaLabel={label()}
        ariaPressed={modifier() !== undefined}
        title={t("screen.key.lockHint")}
        data-modifier-keysym={keysym}
        onClick={(event) => props.onPressModifier(keysym, event, refocus)}
      >
        {label()}
      </Button>
    );
  }

  // The extended key buttons: the phone's accessory row and the desktop Keys
  // popover share them. The accessory row adds the way back to the picture;
  // the popover refocuses the bridge only once it closes.
  function keyButtons(accessory: boolean, includeVault: boolean) {
    const refocus = accessory;
    return (
      <>
        <Button
          variant="quiet"
          size="sm"
          class="screen__key"
          ariaLabel={t("screen.key.escape")}
          title={t("screen.key.escape")}
          onClick={() => props.onTapKey(ESCAPE_KEY, refocus)}
        >
          {t("screen.key.escape")}
        </Button>
        <Button
          variant="quiet"
          size="sm"
          class="screen__key"
          ariaLabel={t("screen.key.tab")}
          title={t("screen.key.tab")}
          onClick={() => props.onTapKey(TAB_KEY, refocus)}
        >
          {t("screen.key.tab")}
        </Button>
        {modifierKey(CTRL_KEY, () => t("screen.key.ctrl"), refocus)}
        {modifierKey(ALT_KEY, () => t("screen.key.alt"), refocus)}
        <Show when={props.capabilities.os === "macos"}>
          {modifierKey(CMD_KEY, () => t("screen.key.cmd"), refocus)}
        </Show>
        <IconButton
          icon="arrow-left"
          label={t("screen.key.left")}
          class="screen__key screen__key--icon"
          onClick={() => props.onTapKey(LEFT_KEY, refocus)}
        />
        <IconButton
          icon="arrow-up"
          label={t("screen.key.up")}
          class="screen__key screen__key--icon"
          onClick={() => props.onTapKey(UP_KEY, refocus)}
        />
        <IconButton
          icon="arrow-down"
          label={t("screen.key.down")}
          class="screen__key screen__key--icon"
          onClick={() => props.onTapKey(DOWN_KEY, refocus)}
        />
        <IconButton
          icon="arrow-right"
          label={t("screen.key.right")}
          class="screen__key screen__key--icon"
          onClick={() => props.onTapKey(RIGHT_KEY, refocus)}
        />
        <Show when={props.capabilities.text}>
          <Button
            variant="quiet"
            size="sm"
            class="screen__key screen__key--paste"
            ariaLabel={t("screen.paste")}
            title={t("screen.paste")}
            onClick={() => props.onPaste(refocus)}
          >
            {t("screen.paste")}
          </Button>
        </Show>
        <Show when={includeVault && props.vaultAvailable}>
          <IconButton
            icon="key"
            label={t("screen.vault")}
            class="screen__key screen__vault-key"
            data-vault-trigger
            ariaHasPopup="dialog"
            ariaExpanded={props.vaultOpen}
            onClick={(event) => props.onVaultButton(event.currentTarget)}
          />
        </Show>
        <Show when={accessory}>
          <Button
            variant="quiet"
            size="sm"
            class="screen__key screen__key--hide"
            ariaLabel={t("screen.hideKeyboard")}
            title={t("screen.hideKeyboard")}
            onClick={props.onHideKeyboard}
          >
            {t("screen.hideKeyboard")}
          </Button>
        </Show>
      </>
    );
  }

  function zoomOutButton() {
    return (
      <IconButton
        icon="minus"
        label={t("screen.zoomOut")}
        class="screen__tool"
        size="md"
        disabled={props.atFit}
        onClick={props.onZoomOut}
      />
    );
  }

  function zoomInButton() {
    return (
      <IconButton
        icon="plus"
        label={t("screen.zoomIn")}
        class="screen__tool"
        size="md"
        disabled={props.atCeiling}
        onClick={props.onZoomIn}
      />
    );
  }

  // The zoom capsule: Fit toggles to 1:1; any other zoom returns to Fit, so
  // the same control resets a picture the reader zoomed by gesture.
  function fitButton() {
    const label = () =>
      props.atFit
        ? t("screen.zoom100Aria")
        : props.atHundred
          ? t("screen.fitAria")
          : t("screen.zoomAria", { percent: props.zoomPercent });
    return (
      <Button
        variant="quiet"
        size="sm"
        class={props.atFit ? "screen__fit screen__fit--on" : "screen__fit"}
        ariaLabel={label()}
        ariaPressed={props.atFit}
        title={props.atFit ? t("screen.zoom100Aria") : t("screen.fitAria")}
        onClick={props.onToggleFitHundred}
      >
        {props.atFit ? t("screen.fit") : `${props.zoomPercent}%`}
      </Button>
    );
  }

  function pasteButton() {
    return (
      <IconButton
        icon="clipboard"
        label={t("screen.paste")}
        class="screen__tool screen__paste"
        size="md"
        variant="soft"
        onClick={() => props.onPaste()}
      />
    );
  }

  function vaultButton() {
    return (
      <IconButton
        icon="key"
        label={t("screen.vault")}
        class="screen__tool screen__vault-btn"
        size="md"
        variant="soft"
        data-vault-trigger
        ariaHasPopup="dialog"
        ariaExpanded={props.vaultOpen}
        onClick={(event) => props.onVaultButton(event.currentTarget)}
      />
    );
  }

  function keyboardButton() {
    return (
      <IconButton
        icon="keyboard"
        label={t("screen.keyboard")}
        class="screen__tool screen__keyboard"
        size="md"
        variant="soft"
        onClick={props.onKeyboard}
      />
    );
  }

  function modeSwitch() {
    return (
      <fieldset
        class="screen__mode"
        aria-label={t("screen.touch.mode")}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        <IconButton
          icon="pointer"
          label={t("screen.touch.direct")}
          ariaPressed={props.touchMode === "direct"}
          class={
            props.touchMode === "direct"
              ? "screen__mode-btn screen__mode-btn--on"
              : "screen__mode-btn"
          }
          onClick={() => props.onSelectTouchMode("direct")}
        />
        <Show when={props.showScrollToggle}>
          <IconButton
            icon="scroll"
            label={t("screen.scrollMode")}
            ariaPressed={props.scrollMode}
            class={
              props.scrollMode
                ? "screen__mode-btn screen__scroll screen__scroll--on"
                : "screen__mode-btn screen__scroll"
            }
            onClick={props.onToggleScroll}
          />
        </Show>
        <IconButton
          icon="trackpad"
          label={t("screen.touch.trackpad")}
          ariaPressed={props.touchMode === "trackpad"}
          class={
            props.touchMode === "trackpad"
              ? "screen__mode-btn screen__mode-btn--on"
              : "screen__mode-btn"
          }
          onClick={() => props.onSelectTouchMode("trackpad")}
        />
      </fieldset>
    );
  }

  function expandButton() {
    return (
      <IconButton
        icon={props.expanded ? "collapse" : "expand"}
        label={props.expanded ? t("screen.collapse") : t("screen.expand")}
        class="screen__tool"
        size="md"
        onClick={props.onExpand}
      />
    );
  }

  return (
    <div class="screen__chrome">
      <Show
        when={props.showKeys}
        fallback={
          <footer class={props.touchActive ? "screen__foot screen__foot--touch" : "screen__foot"}>
            <Show
              when={props.touchActive}
              fallback={
                <div
                  class="screen__tools"
                  role="toolbar"
                  aria-label={t("screen.tools")}
                  onPointerDown={keepKeyFocus}
                  onMouseDown={keepKeyFocus}
                >
                  <Show when={props.controlling}>
                    <Show when={props.controllingText}>{pasteButton()}</Show>
                    <IconButton
                      icon="keyboard"
                      label={t("screen.keys.show")}
                      class="screen__tool screen__keys-btn"
                      size="md"
                      variant="soft"
                      data-keys-trigger
                      ariaHasPopup="dialog"
                      ariaExpanded={props.keysOpen}
                      ref={(element) => {
                        keysTrigger = element;
                      }}
                      onClick={props.onKeysToggle}
                    />
                  </Show>
                  <Show when={props.vaultAvailable}>{vaultButton()}</Show>
                  <span class="screen__spacer" />
                  {zoomOutButton()}
                  {fitButton()}
                  {zoomInButton()}
                  <Show when={!props.immersive}>{expandButton()}</Show>
                </div>
              }
            >
              <Show
                when={props.controllingTouch}
                fallback={
                  <div
                    class="screen__tools screen__tools--touch screen__tools--center"
                    role="toolbar"
                    aria-label={t("screen.tools")}
                    onPointerDown={keepKeyFocus}
                    onMouseDown={keepKeyFocus}
                  >
                    {zoomOutButton()}
                    {fitButton()}
                    {zoomInButton()}
                  </div>
                }
              >
                <div
                  class="screen__tools screen__tools--touch"
                  role="toolbar"
                  aria-label={t("screen.tools")}
                  onPointerDown={keepKeyFocus}
                  onMouseDown={keepKeyFocus}
                >
                  {modeSwitch()}
                  <Show when={props.showKeyboardButton}>{keyboardButton()}</Show>
                  <Show when={props.controllingText}>{pasteButton()}</Show>
                  <Show when={props.vaultAvailable}>{vaultButton()}</Show>
                  <span class="screen__spacer" />
                  {fitButton()}
                </div>
              </Show>
            </Show>
          </footer>
        }
      >
        <div
          class="screen__keys"
          role="toolbar"
          aria-label={t("screen.keys")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
          onDblClick={(event) => {
            const keysym = modifierOf(event);
            if (keysym !== null) props.onLockModifier(keysym, true);
          }}
        >
          {keyButtons(true, true)}
        </div>
      </Show>
      <Show when={props.vaultOpen}>
        <ScreenVaultPicker
          entries={props.vaultEntries}
          anchor={props.vaultAnchor ?? undefined}
          onPick={props.onVaultPick}
          onClose={props.onVaultClose}
        />
      </Show>
      <Show when={props.keysOpen}>
        <ScreenPopover
          anchor={keysTrigger}
          class="screen__keys-pop"
          label={t("screen.keys")}
          minWidth={200}
          maxWidth={320}
          onClose={(via) => props.onKeysClose(via)}
        >
          <p class="screen__pop-title">{t("screen.keys.show")}</p>
          <div
            class="screen__keypad"
            role="toolbar"
            aria-label={t("screen.keys")}
            onPointerDown={keepKeyFocus}
            onMouseDown={keepKeyFocus}
            onDblClick={(event) => {
              const keysym = modifierOf(event);
              if (keysym !== null) props.onLockModifier(keysym, false);
            }}
          >
            {keyButtons(false, false)}
          </div>
        </ScreenPopover>
      </Show>
    </div>
  );
}
