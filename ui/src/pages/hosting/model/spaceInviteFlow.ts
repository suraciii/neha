//! The Space invitation route: lookup, sign-in, registration and acceptance.

import { type Accessor, createEffect, createSignal, type Setter } from "solid-js";
import { t } from "@/shared/i18n";
import { browserLocation } from "@/shared/lib/navigation";
import type { SpaceInvitationLookup, SpaceInviteMode } from "../ui/SpaceInviteView";
import { call, HostError } from "./hostApi";
import type { Account, Config } from "./hostTypes";

interface SpaceInvitationVerification {
  verification_required: boolean;
}

interface RegisteredSpaceInvitation {
  account: Account;
  url: string;
}

export interface SpaceInviteRefs {
  name?: HTMLInputElement;
  email?: HTMLInputElement;
  registerCode?: HTMLInputElement;
  registerPassword?: HTMLInputElement;
}

export interface SpaceInviteDeps {
  busy: Accessor<boolean>;
  withBusy: <T>(action: () => Promise<T>) => Promise<T | undefined>;
  spaceJoining: Accessor<boolean>;
  spaceToken: Accessor<string>;
  account: Accessor<Account | null>;
  config: Accessor<Config | null>;
  setConfig: Setter<Config | null>;
  email: Accessor<string>;
  setEmail: (value: string) => void;
  displayName: Accessor<string>;
  password: Accessor<string>;
  setPassword: (value: string) => void;
  setError: (message: string | null) => void;
  setNotice: (message: string | null) => void;
  setSendingCode: (value: "invite" | "space" | null) => void;
  refs: SpaceInviteRefs;
}

export function createSpaceInviteFlow(deps: SpaceInviteDeps) {
  const [spaceInviteLookup, setSpaceInviteLookup] = createSignal<SpaceInvitationLookup | null>(
    null,
  );
  const [spaceInviteLookupBusy, setSpaceInviteLookupBusy] = createSignal(false);
  const [spaceInviteLookupError, setSpaceInviteLookupError] = createSignal<
    "invalid" | "failed" | null
  >(null);
  const [spaceInviteLookupAttempt, setSpaceInviteLookupAttempt] = createSignal(0);
  const [spaceInviteNeedsName, setSpaceInviteNeedsName] = createSignal(false);
  const [spaceInviteName, setSpaceInviteName] = createSignal("");
  const [spaceInviteNameError, setSpaceInviteNameError] = createSignal<string | null>(null);
  const [spaceInviteMode, setSpaceInviteMode] = createSignal<SpaceInviteMode>("login");
  const [spaceRegisterCode, setSpaceRegisterCode] = createSignal("");
  const [spaceRegisterCodeSent, setSpaceRegisterCodeSent] = createSignal(false);

  function switchSpaceInviteMode(mode: SpaceInviteMode) {
    deps.setError(null);
    deps.setNotice(null);
    deps.setPassword("");
    setSpaceRegisterCode("");
    setSpaceRegisterCodeSent(false);
    setSpaceInviteMode(mode);
  }

  function updateSpaceRegisterEmail(value: string) {
    deps.setEmail(value);
    setSpaceRegisterCode("");
    setSpaceRegisterCodeSent(false);
    deps.setError(null);
    deps.setNotice(null);
  }

  function useExistingSpaceAccount() {
    switchSpaceInviteMode("login");
    deps.setError(t("host.space_register.account_exists"));
  }

  function invalidateSpaceInvitation() {
    setSpaceInviteLookup(null);
    setSpaceInviteLookupError("invalid");
  }

  function acceptSpaceInvitation(event: SubmitEvent) {
    event.preventDefault();
    const value = deps.spaceToken();
    if (!value || !spaceInviteLookup()) return;
    void deps
      .withBusy(async () => {
        const named = spaceInviteNeedsName();
        const localName = spaceInviteName().trim();
        if (named && ([...localName].length < 1 || [...localName].length > 64)) {
          setSpaceInviteNameError(t("host.space_invite.name_invalid"));
          return;
        }
        setSpaceInviteNameError(null);
        let answer: { url: string };
        try {
          answer = await call<{ url: string }>("POST", "/api/host/space-invitations/accept", {
            token: value,
            ...(named ? { display_name: localName } : {}),
          });
        } catch (reason) {
          if (
            reason instanceof HostError &&
            reason.status === 409 &&
            reason.code === "name_taken"
          ) {
            if (!spaceInviteNeedsName()) {
              setSpaceInviteName(deps.account()?.display_name.trim() ?? "");
            }
            setSpaceInviteNameError(t("host.space_invite.name_taken"));
            setSpaceInviteNeedsName(true);
            return;
          }
          if (
            reason instanceof HostError &&
            (reason.status === 400 || reason.status === 404 || reason.status === 410)
          ) {
            setSpaceInviteLookup(null);
            setSpaceInviteLookupError("invalid");
            return;
          }
          if (reason instanceof HostError && reason.status === 401) {
            deps.setConfig((current) => (current ? { ...current, account: null } : current));
            deps.setPassword("");
            setSpaceInviteNeedsName(false);
            setSpaceInviteName("");
            setSpaceInviteNameError(null);
            return;
          }
          throw reason;
        }
        if (!answer || typeof answer.url !== "string" || !answer.url) {
          throw new HostError(t("host.error.generic"));
        }
        deps.setNotice(t("host.space_invite.opening"));
        browserLocation.assign(answer.url);
      })
      .finally(() => {
        if (spaceInviteNeedsName() && spaceInviteNameError()) {
          queueMicrotask(() => {
            deps.refs.name?.focus();
            deps.refs.name?.select();
          });
        }
      });
  }

  function sendSpaceRegisterCode() {
    const value = deps.spaceToken();
    const address = deps.email().trim();
    if (!value || deps.busy()) return;
    if (!address) {
      deps.setError(t("host.space_register.email_required"));
      queueMicrotask(() => deps.refs.email?.focus());
      return;
    }
    void deps
      .withBusy(async () => {
        deps.setSendingCode("space");
        try {
          const answer = await call<SpaceInvitationVerification>(
            "POST",
            "/api/host/space-invitations/verify",
            { token: value, email: address },
          );
          if (typeof answer?.verification_required !== "boolean") {
            throw new HostError(t("host.error.generic"));
          }
          setSpaceRegisterCode("");
          setSpaceRegisterCodeSent(answer.verification_required);
          if (!answer.verification_required) return false;
          deps.setNotice(t("host.space_register.code_sent", { email: address }));
          return true;
        } catch (reason) {
          if (
            reason instanceof HostError &&
            reason.status === 409 &&
            reason.code === "account_exists"
          ) {
            useExistingSpaceAccount();
            return false;
          }
          if (reason instanceof HostError && reason.code === "invalid_email_code") {
            deps.setError(t("host.space_register.code_invalid"));
            return false;
          }
          if (
            reason instanceof HostError &&
            (reason.status === 400 || reason.status === 404 || reason.status === 410)
          ) {
            invalidateSpaceInvitation();
            return false;
          }
          if (reason instanceof HostError && reason.status === 429) {
            deps.setError(t("host.space_register.rate_limited"));
            return false;
          }
          throw reason;
        } finally {
          deps.setSendingCode(null);
        }
      })
      .then((sent) => {
        if (sent) queueMicrotask(() => deps.refs.registerCode?.focus());
      });
  }

  function registerSpaceInvitation(event: SubmitEvent) {
    event.preventDefault();
    const value = deps.spaceToken();
    if (!value || deps.busy()) return;
    const address = deps.email().trim();
    const name = deps.displayName().trim();
    const code = spaceRegisterCode().trim();
    if (!address) {
      deps.setError(t("host.space_register.email_required"));
      queueMicrotask(() => deps.refs.email?.focus());
      return;
    }
    if (!name) {
      deps.setError(t("host.space_register.name_required"));
      return;
    }
    if (deps.password().length < 8) {
      deps.setError(t("host.space_register.password_short"));
      queueMicrotask(() => deps.refs.registerPassword?.focus());
      return;
    }
    if (deps.config()?.email_verification === true) {
      if (!spaceRegisterCodeSent()) {
        deps.setError(t("host.space_register.code_required"));
        return;
      }
      if (!/^[0-9]{6}$/.test(code)) {
        deps.setError(t("host.space_register.code_invalid"));
        queueMicrotask(() => deps.refs.registerCode?.focus());
        return;
      }
    }

    let focusEmail = false;
    let focusName = false;
    void deps
      .withBusy(async () => {
        let answer: RegisteredSpaceInvitation;
        try {
          answer = await call<RegisteredSpaceInvitation>(
            "POST",
            "/api/host/space-invitations/register",
            {
              token: value,
              email: address,
              display_name: name,
              password: deps.password(),
              ...(deps.config()?.email_verification === true ? { code } : {}),
            },
          );
        } catch (reason) {
          if (
            reason instanceof HostError &&
            reason.status === 409 &&
            reason.code === "account_exists"
          ) {
            focusEmail = true;
            useExistingSpaceAccount();
            return;
          }
          if (
            reason instanceof HostError &&
            reason.status === 409 &&
            reason.code === "name_taken"
          ) {
            if (reason.account) {
              deps.setConfig((current) =>
                current ? { ...current, account: reason.account } : current,
              );
            } else {
              const refreshed = await call<Config>("GET", "/api/host/config").catch(() => null);
              if (refreshed) deps.setConfig(refreshed);
            }
            deps.setPassword("");
            setSpaceRegisterCode("");
            setSpaceRegisterCodeSent(false);
            setSpaceInviteMode("login");
            setSpaceInviteNeedsName(true);
            setSpaceInviteName(name || reason.account?.display_name || "");
            setSpaceInviteNameError(t("host.space_invite.name_taken"));
            focusName = true;
            return;
          }
          if (reason instanceof HostError && reason.code === "invalid_email_code") {
            deps.setError(t("host.space_register.code_invalid"));
            return;
          }
          if (
            reason instanceof HostError &&
            (reason.status === 400 || reason.status === 404 || reason.status === 410)
          ) {
            invalidateSpaceInvitation();
            return;
          }
          if (reason instanceof HostError && reason.status === 429) {
            deps.setError(t("host.space_register.rate_limited"));
            return;
          }
          throw reason;
        }
        if (!answer || typeof answer.url !== "string" || !answer.url || !answer.account) {
          throw new HostError(t("host.error.generic"));
        }
        deps.setNotice(t("host.space_invite.opening"));
        browserLocation.assign(answer.url);
      })
      .finally(() => {
        if (focusEmail) queueMicrotask(() => deps.refs.email?.focus());
        if (focusName)
          queueMicrotask(() => {
            deps.refs.name?.focus();
            deps.refs.name?.select();
          });
      });
  }

  let spaceInviteLookupGeneration = 0;
  createEffect(
    () => ({
      joining: deps.spaceJoining(),
      value: deps.spaceToken(),
      attempt: spaceInviteLookupAttempt(),
    }),
    ({ joining: isJoining, value }) => {
      const generation = ++spaceInviteLookupGeneration;
      setSpaceInviteLookup(null);
      setSpaceInviteLookupError(null);
      setSpaceInviteNeedsName(false);
      setSpaceInviteName("");
      setSpaceInviteNameError(null);
      setSpaceInviteMode("login");
      setSpaceRegisterCode("");
      setSpaceRegisterCodeSent(false);
      if (!isJoining || !value) {
        setSpaceInviteLookupBusy(false);
        return;
      }

      setSpaceInviteLookupBusy(true);
      void call<SpaceInvitationLookup>("POST", "/api/host/space-invitations/lookup", {
        token: value,
      })
        .then((answer) => {
          if (generation !== spaceInviteLookupGeneration) return;
          if (
            !answer ||
            typeof answer.space_name !== "string" ||
            typeof answer.space_address !== "string" ||
            typeof answer.inviter !== "string" ||
            answer.role !== "member"
          ) {
            throw new HostError(t("host.error.generic"));
          }
          setSpaceInviteLookup(answer);
        })
        .catch((reason: unknown) => {
          if (generation !== spaceInviteLookupGeneration) return;
          setSpaceInviteLookupError(
            reason instanceof HostError &&
              (reason.status === 400 || reason.status === 404 || reason.status === 410)
              ? "invalid"
              : "failed",
          );
        })
        .finally(() => {
          if (generation === spaceInviteLookupGeneration) setSpaceInviteLookupBusy(false);
        });
    },
  );

  return {
    spaceInviteLookup,
    spaceInviteLookupBusy,
    spaceInviteLookupError,
    spaceInviteLookupAttempt,
    setSpaceInviteLookupAttempt,
    spaceInviteNeedsName,
    spaceInviteName,
    setSpaceInviteName,
    spaceInviteNameError,
    setSpaceInviteNameError,
    spaceInviteMode,
    spaceRegisterCode,
    setSpaceRegisterCode,
    spaceRegisterCodeSent,
    switchSpaceInviteMode,
    updateSpaceRegisterEmail,
    acceptSpaceInvitation,
    sendSpaceRegisterCode,
    registerSpaceInvitation,
  };
}
