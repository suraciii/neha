// The Screen panel's Vault picker: the saved login entries it can offer, the
// one read it makes when the Chat has not loaded them, the picker's focus
// anchor, and filling one login field through the Space without a saved value
// ever reaching this client.
import { createMemo, createSignal, untrack } from "solid-js";
import type { Commands, VaultEntry } from "@/shared/api";
import type { VaultFillField } from "@/shared/lib/vault";
import { vaultFillEntries } from "@/shared/lib/vault";
import type { ScreenCapabilities, ScreenState } from "../model/screen";

export interface ScreenVaultInputs {
  props: {
    vaultEntries?: VaultEntry[];
    commands?: Commands;
    immersive?: boolean;
  };
  state: () => ScreenState;
  readOnly: () => boolean;
  controlled: () => boolean;
  capabilities: () => ScreenCapabilities;
  inputMode: () => "mouse" | "touch";
  keyboardOpen: () => boolean;
  setKeyboardOpen: (open: boolean) => void;
  handleKeyboardChange: (open: boolean) => void;
  focusTextInput: (openKeyboard?: boolean) => void;
  typingFocused: () => boolean;
  inputFlush: () => void;
  clearInputError: () => void;
  vaultFill: (entry: string, field: string) => void;
  armClickSwallow: () => void;
  setKeysOpen: (open: boolean) => void;
  root: () => HTMLElement | undefined;
  surfaceTarget: () => HTMLElement | undefined;
  canvas: () => HTMLCanvasElement | null | undefined;
}

export function createScreenVault(inputs: ScreenVaultInputs) {
  const {
    props,
    state,
    readOnly,
    controlled,
    capabilities,
    inputMode,
    keyboardOpen,
    setKeyboardOpen,
    handleKeyboardChange,
    focusTextInput,
    typingFocused,
    inputFlush,
    clearInputError: reportInputErrorClear,
    vaultFill,
    armClickSwallow,
    setKeysOpen,
    root,
    surfaceTarget,
    canvas,
  } = inputs;
  const [vaultOpen, setVaultOpen] = createSignal(false);
  // Where the Vault picker was opened from, so closing it returns focus to the
  // right place.
  let vaultTrigger: HTMLElement | null = null;
  // Once the parent's Vault list has entries it is authoritative: deleting an
  // entry there must not leave the panel's own earlier fetch behind.
  let parentVaultAuthoritative = false;
  // The saved login entries this panel can offer to fill, and whether the
  // Space and the entry list allow the Vault button at all.
  const [fetchedVault, setFetchedVault] = createSignal<VaultEntry[]>([]);
  const allVaultEntries = createMemo(() => {
    const parent = props.vaultEntries ?? [];
    if (parent.length > 0 || parentVaultAuthoritative) return parent;
    const byEntry = new Map<string, VaultEntry>();
    for (const entry of fetchedVault()) byEntry.set(entry.entry, entry);
    for (const entry of parent) byEntry.set(entry.entry, entry);
    return [...byEntry.values()];
  });
  const fillEntries = createMemo(() => vaultFillEntries(allVaultEntries()));
  let vaultFetchStarted = false;
  let vaultPanelAlive = true;
  const vaultAvailable = () =>
    state() === "live" &&
    controlled() &&
    !readOnly() &&
    capabilities().vault_fill &&
    fillEntries().length > 0;

  function dispose() {
    vaultPanelAlive = false;
  }

  function syncParentEntries(hasParentEntries: boolean) {
    if (!hasParentEntries) return;
    parentVaultAuthoritative = true;
    if (untrack(() => fetchedVault().length) > 0) setFetchedVault([]);
  }

  function fetchKey(): string {
    if (
      vaultFetchStarted ||
      parentVaultAuthoritative ||
      vaultFillEntries(props.vaultEntries).length > 0 ||
      props.commands === undefined ||
      readOnly() ||
      state() !== "live" ||
      !capabilities().vault_fill
    ) {
      return "";
    }
    return "vault";
  }

  function loadOnce(commands: Commands | undefined) {
    vaultFetchStarted = true;
    if (commands === undefined) return;
    void commands.command("vault_list", {}).then(
      (list) => {
        if (vaultPanelAlive) setFetchedVault(list.entries);
      },
      () => {
        // A failed read leaves the button hidden; the next screen can retry.
      },
    );
  }

  // Opens the Vault picker from the footer or the key row. The trigger and the
  // soft keyboard's state are remembered so closing returns focus where the
  // reader was.
  function openVaultPicker(trigger?: HTMLElement | null) {
    if (!untrack(vaultAvailable)) return;
    setKeysOpen(false);
    vaultTrigger =
      trigger ?? (document.activeElement instanceof HTMLElement ? document.activeElement : null);
    setVaultOpen(true);
  }

  // Closing the picker returns typing focus on a desktop without ever marking
  // the soft keyboard open. On a phone only a real click restores a keyboard
  // that was already open; a picker opened with the keyboard closed never
  // forces it back up. Focus restoration waits for the picker to leave the
  // DOM and lands on a control that survives it, so a dismissed key-row
  // trigger cannot drop focus onto document.body.
  function focusStableVaultAnchor() {
    const run = () => {
      const fresh = root()?.querySelector<HTMLElement>("[data-vault-trigger]");
      if (fresh?.isConnected) {
        fresh.focus({ preventScroll: true });
        return;
      }
      if (vaultTrigger?.isConnected) {
        vaultTrigger.focus({ preventScroll: true });
        return;
      }
      const surface = surfaceTarget();
      if (surface?.isConnected) {
        surface.focus({ preventScroll: true });
        return;
      }
      const picture = canvas();
      if (picture?.isConnected) picture.focus({ preventScroll: true });
    };
    if (typeof queueMicrotask === "function") queueMicrotask(run);
    else run();
  }

  function closeVaultPicker(via: "pointer" | "key" | "panel" | "pick" | "trigger" = "panel") {
    if (via === "pointer") armClickSwallow();
    if (!untrack(vaultOpen)) return;
    const wasKeyboard = untrack(keyboardOpen);
    setVaultOpen(false);
    untrack(() => {
      const live = controlled() && !readOnly() && state() === "live";
      const click = via === "pick" || via === "trigger";
      if (live && inputMode() === "mouse") {
        // The desktop field takes typing again silently; a mouse click never
        // opens a soft keyboard, so the panel's keyboard state stays closed.
        focusTextInput();
        if (wasKeyboard) {
          setKeyboardOpen(false);
          handleKeyboardChange(false);
        }
        if (typingFocused()) return;
        focusStableVaultAnchor();
        return;
      }
      if (live && click && wasKeyboard) {
        focusTextInput(true);
        if (typingFocused()) {
          setKeyboardOpen(true);
          return;
        }
      }
      // The soft keyboard is closed (or was never open): roll the frozen view
      // back and keep focus on a control that survives the picker.
      setKeyboardOpen(false);
      if (wasKeyboard) {
        handleKeyboardChange(false);
      }
      focusStableVaultAnchor();
    });
  }

  // Picks a field: only the entry's name and the field's key are sent to the
  // Space, which unseals and injects the value server-side. The picker closes
  // straight away and the typing focus is restored.
  function pickVault(entry: VaultEntry, field: VaultFillField) {
    reportInputErrorClear();
    inputFlush();
    vaultFill(entry.name, field.key);
    closeVaultPicker("pick");
  }

  return {
    vaultOpen,
    setVaultOpen,
    fillEntries,
    vaultAvailable,
    openVaultPicker,
    closeVaultPicker,
    pickVault,
    vaultTrigger: () => vaultTrigger,
    syncParentEntries,
    fetchKey,
    loadOnce,
    dispose,
  };
}
