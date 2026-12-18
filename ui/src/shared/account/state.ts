import { createSignal } from "solid-js";

export type SessionsStatus = "idle" | "loading" | "ready" | "error";
export type ReadStatus = SessionsStatus;

// Whether signing out this client would lock the User out of a personal Local
// Space. Only the bundled Desktop Space page has no other browser entry to
// recover through, and signing out is safe only once the Space has confirmed a
// password or passkey exists. An identity that has not loaded yet — or whose
// read failed — fails closed, so the sign-out controls never flash in before
// the Space answers.
export function lockedOutIfSignedOut(input: {
  soloLocal: boolean;
  isDesktopClient: boolean;
  hasPassword: boolean | null | undefined;
  hasPasskey: boolean | null | undefined;
}): boolean {
  return (
    input.soloLocal &&
    input.isDesktopClient &&
    input.hasPassword !== true &&
    input.hasPasskey !== true
  );
}

export function createAccountSectionState() {
  const [armedSignOutEverywhere, setArmedSignOutEverywhere] = createSignal(false);
  const [armedPasskeyRemove, setArmedPasskeyRemove] = createSignal<string | null>(null);
  const [currentPassword, setCurrentPassword] = createSignal("");
  const [newPassword, setNewPassword] = createSignal("");
  const [againPassword, setAgainPassword] = createSignal("");
  const [passwordError, setPasswordError] = createSignal<string | null>(null);
  const [passwordChanged, setPasswordChanged] = createSignal(false);
  return {
    armedSignOutEverywhere,
    setArmedSignOutEverywhere,
    armedPasskeyRemove,
    setArmedPasskeyRemove,
    currentPassword,
    setCurrentPassword,
    newPassword,
    setNewPassword,
    againPassword,
    setAgainPassword,
    passwordError,
    setPasswordError,
    passwordChanged,
    setPasswordChanged,
  };
}
