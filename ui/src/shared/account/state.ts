import { createSignal } from "solid-js";

export { lockedOutIfSignedOut } from "@/shared/lib/navigation";

export type SessionsStatus = "idle" | "loading" | "ready" | "error";
export type ReadStatus = SessionsStatus;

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
