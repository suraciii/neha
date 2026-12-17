import { Show } from "solid-js";
import type { VaultEntry } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { VaultFillField } from "@/shared/lib/vault";
import Icon from "@/shared/ui/Icon";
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

// Panel buttons that should not steal focus from the hidden field.
function keepKeyFocus(event: Event) {
  event.preventDefault();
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
  const modifierState = (keysym: number) =>
    props.modifiers.find((modifier) => modifier.keysym === keysym);

  function modifierKey(keysym: number, label: () => string, refocus = true) {
    return (
      <button
        class={
          modifierState(keysym)?.locked === true
            ? "screen__key screen__key--on screen__key--locked"
            : modifierState(keysym) !== undefined
              ? "screen__key screen__key--on"
              : "screen__key"
        }
        type="button"
        aria-label={label()}
        aria-pressed={modifierState(keysym) !== undefined ? "true" : "false"}
        title={t("screen.key.lockHint")}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
        onClick={(event) => props.onPressModifier(keysym, event, refocus)}
        onDblClick={() => props.onLockModifier(keysym, refocus)}
      >
        {label()}
      </button>
    );
  }

  // The extended key buttons: the phone's accessory row and the desktop Keys
  // popover share them. The accessory row adds the way back to the picture;
  // the popover refocuses the bridge only once it closes.
  function keyButtons(accessory: boolean, includeVault: boolean) {
    const refocus = accessory;
    return (
      <>
        <button
          class="screen__key"
          type="button"
          aria-label={t("screen.key.escape")}
          title={t("screen.key.escape")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
          onClick={() => props.onTapKey(ESCAPE_KEY, refocus)}
        >
          {t("screen.key.escape")}
        </button>
        <button
          class="screen__key"
          type="button"
          aria-label={t("screen.key.tab")}
          title={t("screen.key.tab")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
          onClick={() => props.onTapKey(TAB_KEY, refocus)}
        >
          {t("screen.key.tab")}
        </button>
        {modifierKey(CTRL_KEY, () => t("screen.key.ctrl"), refocus)}
        {modifierKey(ALT_KEY, () => t("screen.key.alt"), refocus)}
        <Show when={props.capabilities.os === "macos"}>
          {modifierKey(CMD_KEY, () => t("screen.key.cmd"), refocus)}
        </Show>
        <button
          class="screen__key"
          type="button"
          aria-label={t("screen.key.left")}
          title={t("screen.key.left")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
          onClick={() => props.onTapKey(LEFT_KEY, refocus)}
        >
          <Icon name="arrow-left" size="sm" />
        </button>
        <button
          class="screen__key"
          type="button"
          aria-label={t("screen.key.up")}
          title={t("screen.key.up")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
          onClick={() => props.onTapKey(UP_KEY, refocus)}
        >
          <Icon name="arrow-up" size="sm" />
        </button>
        <button
          class="screen__key"
          type="button"
          aria-label={t("screen.key.down")}
          title={t("screen.key.down")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
          onClick={() => props.onTapKey(DOWN_KEY, refocus)}
        >
          <Icon name="arrow-down" size="sm" />
        </button>
        <button
          class="screen__key"
          type="button"
          aria-label={t("screen.key.right")}
          title={t("screen.key.right")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
          onClick={() => props.onTapKey(RIGHT_KEY, refocus)}
        >
          <Icon name="arrow-right" size="sm" />
        </button>
        <Show when={props.capabilities.text}>
          <button
            class="screen__key screen__key--paste"
            type="button"
            aria-label={t("screen.paste")}
            title={t("screen.paste")}
            onClick={() => props.onPaste(refocus)}
            onPointerDown={keepKeyFocus}
            onMouseDown={keepKeyFocus}
          >
            {t("screen.paste")}
          </button>
        </Show>
        <Show when={includeVault && props.vaultAvailable}>
          <button
            class="screen__key screen__vault-key"
            type="button"
            data-vault-trigger
            aria-label={t("screen.vault")}
            title={t("screen.vault")}
            aria-haspopup="dialog"
            aria-expanded={props.vaultOpen ? "true" : "false"}
            onClick={(event) => props.onVaultButton(event.currentTarget)}
            onPointerDown={keepKeyFocus}
            onMouseDown={keepKeyFocus}
          >
            <Icon name="key" size="sm" />
            <span>{t("screen.vault")}</span>
          </button>
        </Show>
        <Show when={accessory}>
          <button
            class="screen__key screen__key--hide"
            type="button"
            aria-label={t("screen.hideKeyboard")}
            title={t("screen.hideKeyboard")}
            onClick={props.onHideKeyboard}
            onPointerDown={keepKeyFocus}
            onMouseDown={keepKeyFocus}
          >
            {t("screen.hideKeyboard")}
          </button>
        </Show>
      </>
    );
  }

  function zoomOutButton() {
    return (
      <button
        class="screen__tool"
        type="button"
        onClick={props.onZoomOut}
        disabled={props.atFit}
        aria-label={t("screen.zoomOut")}
        title={t("screen.zoomOut")}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        <Icon name="minus" size="sm" />
      </button>
    );
  }

  function zoomInButton() {
    return (
      <button
        class="screen__tool"
        type="button"
        onClick={props.onZoomIn}
        disabled={props.atCeiling}
        aria-label={t("screen.zoomIn")}
        title={t("screen.zoomIn")}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        <Icon name="plus" size="sm" />
      </button>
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
      <button
        class={props.atFit ? "screen__fit screen__fit--on" : "screen__fit"}
        type="button"
        onClick={props.onToggleFitHundred}
        aria-label={label()}
        aria-pressed={props.atFit ? "true" : "false"}
        title={props.atFit ? t("screen.zoom100Aria") : t("screen.fitAria")}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        {props.atFit ? t("screen.fit") : `${props.zoomPercent}%`}
      </button>
    );
  }

  function pasteButton() {
    return (
      <button
        class="screen__tool screen__paste"
        type="button"
        onClick={() => props.onPaste()}
        aria-label={t("screen.paste")}
        title={t("screen.paste")}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        <Icon name="clipboard" size="sm" />
      </button>
    );
  }

  function vaultButton() {
    return (
      <button
        class="screen__tool screen__vault-btn"
        type="button"
        data-vault-trigger
        onClick={(event) => props.onVaultButton(event.currentTarget)}
        aria-label={t("screen.vault")}
        title={t("screen.vault")}
        aria-haspopup="dialog"
        aria-expanded={props.vaultOpen ? "true" : "false"}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        <Icon name="key" size="sm" />
      </button>
    );
  }

  function keyboardButton() {
    return (
      <button
        class="screen__tool screen__keyboard"
        type="button"
        onClick={props.onKeyboard}
        aria-label={t("screen.keyboard")}
        title={t("screen.keyboard")}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        <Icon name="keyboard" size="sm" />
      </button>
    );
  }

  function modeSwitch() {
    return (
      <fieldset class="screen__mode" aria-label={t("screen.touch.mode")}>
        <button
          class={
            props.touchMode === "direct"
              ? "screen__mode-btn screen__mode-btn--on"
              : "screen__mode-btn"
          }
          type="button"
          aria-label={t("screen.touch.direct")}
          title={t("screen.touch.direct")}
          aria-pressed={props.touchMode === "direct" ? "true" : "false"}
          onClick={() => props.onSelectTouchMode("direct")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
        >
          <Icon name="pointer" size="sm" />
        </button>
        <Show when={props.showScrollToggle}>
          <button
            class={
              props.scrollMode
                ? "screen__mode-btn screen__scroll screen__scroll--on"
                : "screen__mode-btn screen__scroll"
            }
            type="button"
            onClick={props.onToggleScroll}
            aria-label={t("screen.scrollMode")}
            title={t("screen.scrollMode")}
            aria-pressed={props.scrollMode ? "true" : "false"}
            onPointerDown={keepKeyFocus}
            onMouseDown={keepKeyFocus}
          >
            <Icon name="scroll" size="sm" />
          </button>
        </Show>
        <button
          class={
            props.touchMode === "trackpad"
              ? "screen__mode-btn screen__mode-btn--on"
              : "screen__mode-btn"
          }
          type="button"
          aria-label={t("screen.touch.trackpad")}
          title={t("screen.touch.trackpad")}
          aria-pressed={props.touchMode === "trackpad" ? "true" : "false"}
          onClick={() => props.onSelectTouchMode("trackpad")}
          onPointerDown={keepKeyFocus}
          onMouseDown={keepKeyFocus}
        >
          <Icon name="trackpad" size="sm" />
        </button>
      </fieldset>
    );
  }

  function expandButton() {
    return (
      <button
        class="screen__tool"
        type="button"
        onClick={props.onExpand}
        aria-label={props.expanded ? t("screen.collapse") : t("screen.expand")}
        title={props.expanded ? t("screen.collapse") : t("screen.expand")}
        onPointerDown={keepKeyFocus}
        onMouseDown={keepKeyFocus}
      >
        <Icon name={props.expanded ? "collapse" : "expand"} size="sm" />
      </button>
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
                <div class="screen__tools" role="toolbar" aria-label={t("screen.tools")}>
                  <Show when={props.controlling}>
                    <Show when={props.controllingText}>{pasteButton()}</Show>
                    <button
                      class="screen__tool screen__keys-btn"
                      type="button"
                      data-keys-trigger
                      aria-label={t("screen.keys.show")}
                      title={t("screen.keys.show")}
                      aria-haspopup="dialog"
                      aria-expanded={props.keysOpen ? "true" : "false"}
                      onClick={props.onKeysToggle}
                      onPointerDown={keepKeyFocus}
                      onMouseDown={keepKeyFocus}
                    >
                      <Icon name="keyboard" size="sm" />
                    </button>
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
        <div class="screen__keys" role="toolbar" aria-label={t("screen.keys")}>
          {keyButtons(true, true)}
        </div>
      </Show>
      <Show when={props.vaultOpen}>
        <ScreenVaultPicker
          entries={props.vaultEntries}
          onPick={props.onVaultPick}
          onClose={props.onVaultClose}
          isTrigger={(target) => target.closest("[data-vault-trigger]") !== null}
        />
      </Show>
      <Show when={props.keysOpen}>
        <ScreenPopover
          class="screen__pop screen__keys-pop"
          label={t("screen.keys")}
          trigger="[data-keys-trigger]"
          onClose={(via) => props.onKeysClose(via)}
        >
          <p class="screen__pop-title">{t("screen.keys.show")}</p>
          <div class="screen__keypad" role="toolbar" aria-label={t("screen.keys")}>
            {keyButtons(false, false)}
          </div>
        </ScreenPopover>
      </Show>
    </div>
  );
}
