//! The Console's Your Spaces section: email verification, Space cards, and
//! creation. Joining another Space lives in Invitations.

import { createEffect, createSignal, For, Show } from "solid-js";
import { createResendCooldown } from "@/shared/authentication";
import { t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import type { Account, Space } from "../model/hostTypes";

export interface SpacesHomeState {
  /** From ConsoleApp's Account accessor. */
  account: Account | null;
  /** From ConsoleApp's spaces signal. */
  spaces: Space[];
  /** From ConsoleApp's ownedSpaceCount accessor. */
  ownedSpaceCount: number;
  /** From ConsoleApp's busy signal. */
  busy: boolean;
  /** Whether the Deployment offers creating a Space at all. */
  canCreate: boolean;
  /** Whether one origin serves both the Control Plane and its one Space. */
  singleOrigin: boolean;
  /** From ConsoleApp's spaceName signal. */
  spaceName: string;
  /** From ConsoleApp's spaceAddress signal. */
  spaceAddress: string;
  /** From ConsoleApp's configured email-verification flag. */
  emailVerification: boolean;
  /** Whether a verified email unlocks the Deployment's one-time credit. */
  initialCreditEnabled: boolean;
  /** From ConsoleApp's emailCode signal. */
  emailCode: string;
  /** From ConsoleApp's emailCodeSent signal. */
  emailCodeSent: boolean;
  /** From ConsoleApp's emailCodeBusy signal. */
  emailCodeBusy: "request" | "verify" | null;
  /** From ConsoleApp's emailVerificationError signal. */
  emailVerificationError: string | null;
}

export interface SpacesHomeActions {
  /** From ConsoleApp's setSpaceName signal setter. */
  setSpaceName: (value: string) => void;
  /** From ConsoleApp's setSpaceAddress signal setter. */
  setSpaceAddress: (value: string) => void;
  /** From ConsoleApp's setEmailCode signal setter. */
  setEmailCode: (value: string) => void;
  /** From ConsoleApp's setEmailVerificationError signal setter. */
  setEmailVerificationError: (message: string | null) => void;
  /** From ConsoleApp's ownsSpace predicate. */
  ownsSpace: (space: Space) => boolean;
  /** From ConsoleApp's create handler. */
  create: (event: SubmitEvent) => Promise<boolean>;
  /** From ConsoleApp's requestEmailCode handler. */
  requestEmailCode: () => Promise<boolean>;
  /** From ConsoleApp's verifyEmail handler. */
  verifyEmail: (event: SubmitEvent) => void;
  /** From ConsoleApp's requestDeleteSpace handler. */
  requestDeleteSpace: (space: Space, trigger: HTMLButtonElement) => void;
  /** From ConsoleApp's requestLeaveSpace handler. */
  requestLeaveSpace: (space: Space, trigger: HTMLButtonElement) => void;
  /** From ConsoleApp's open handler. */
  open: (space: Space) => void;
  /** From ConsoleApp's openSettings handler. */
  openSettings: (space: Space) => void;
}

export interface SpacesHomeRefs {
  /** From ConsoleApp's spaceActionRefs.spacesHeading assignment. */
  setSpacesHeading: (element: HTMLHeadingElement) => void;
  /** From ConsoleApp's emailCodeInput assignment. */
  setEmailCodeInput: (element: HTMLInputElement) => void;
}

export interface SpacesHomeProps {
  /** Property getters preserve Solid's original per-read reactivity. */
  state: SpacesHomeState;
  /** Callbacks keep their original identities and invocation timing. */
  actions: SpacesHomeActions;
  /** The focus and selection refs owned by ConsoleApp. */
  refs: SpacesHomeRefs;
  /** From ConsoleApp's configured deployment domain. */
  domain: string;
  /** From ConsoleApp's deployment origin, which an invitation must belong to. */
  origin: string;
}

export default function SpacesHome(props: SpacesHomeProps) {
  const menuTriggers = new Map<string, HTMLButtonElement>();
  const [creating, setCreating] = createSignal(false);
  const cooldown = createResendCooldown(60);
  let headingElement: HTMLHeadingElement | undefined;
  let createTrigger: HTMLButtonElement | undefined;
  let createNameInput: HTMLInputElement | undefined;

  // A quota names how many Spaces the Account may own in all, so a full quota
  // is the count already owned. The Deployment's own capability decides whether
  // creation is offered; the quota then decides whether it can succeed now.
  const quota = () => props.state.account?.space_quota ?? 0;
  const canCreate = () =>
    props.state.canCreate && quota() > 0 && props.state.ownedSpaceCount < quota();
  const createNote = () =>
    props.state.canCreate
      ? quota() === 0
        ? t("console.spaces.quotaZero")
        : t("console.spaces.quotaFull", {
            used: props.state.ownedSpaceCount,
            total: quota(),
          })
      : null;

  function closeCreate(restoreTo?: HTMLButtonElement) {
    setCreating(false);
    if (restoreTo) queueMicrotask(() => restoreTo.focus());
  }

  function toggleCreate() {
    if (creating()) {
      if (props.state.spaces.length === 0) return;
      closeCreate(createTrigger);
      return;
    }
    setCreating(true);
    queueMicrotask(() => createNameInput?.focus());
  }

  createEffect(
    () => (creating() ? "create" : null),
    (panel) => {
      if (panel === null) return;
      return openShortcutLayer({
        id: "host-create-space-panel",
        close: () => closeCreate(createTrigger),
      });
    },
  );

  // A different Account asks for a code at a different address, so it starts a
  // fresh wait instead of inheriting the previous one.
  createEffect(
    () => props.state.account?.email,
    () => cooldown.reset(),
  );

  async function requestEmailCode() {
    if (await props.actions.requestEmailCode()) cooldown.start();
  }

  // Append the wait to the button's own words, so the translated labels keep
  // their wording and only the seconds change.
  const verifyLabel = (idle: "send" | "resend") => {
    const label = t(idle === "send" ? "console.verify.send" : "console.verify.resend");
    return cooldown.active() ? `${label} (${cooldown.remaining()}s)` : label;
  };

  async function submitCreate(event: SubmitEvent) {
    if (await props.actions.create(event)) {
      setCreating(false);
      queueMicrotask(() => headingElement?.focus());
    }
  }

  // Your Spaces lists opening, deleting, and leaving a Space: a Space's name,
  // Members, and Invitations belong to its own Settings. A Member therefore
  // sees no administration action and no ellipsis. A SingleOrigin Hosted
  // Deployment has one Space at its own origin, so deleting it is never
  // offered and the Owner sees no ellipsis either.
  function spaceMenuItems(space: Space): ActionMenuItem[] {
    const items: ActionMenuItem[] = [];
    if (!props.state.singleOrigin && props.actions.ownsSpace(space)) {
      items.push({
        label: t("console.space_delete.action"),
        ariaLabel: t("console.space_delete.aria", { name: space.name }),
        danger: true,
        disabled: props.state.busy,
        onSelect: () => {
          const trigger = menuTriggers.get(space.id);
          if (trigger) props.actions.requestDeleteSpace(space, trigger);
        },
      });
    }
    return items;
  }

  return (
    <>
      <section class="host__section">
        <div class="host__spaces-head">
          <div class="host__spaces-title">
            <h1
              ref={(element) => {
                headingElement = element;
                props.refs.setSpacesHeading(element);
              }}
              tabindex="-1"
            >
              {t("console.spaces.title")}
            </h1>
            <Show when={props.state.canCreate}>
              <span class="host__muted">
                {t("console.spaces.quota", {
                  used: props.state.ownedSpaceCount,
                  total: props.state.account?.space_quota ?? 0,
                })}
              </span>
            </Show>
          </div>
          <div class="host__spaces-actions">
            <Show when={canCreate()}>
              <button
                ref={(element) => {
                  createTrigger = element;
                }}
                class="btn btn--quiet"
                type="button"
                aria-expanded={creating() ? "true" : "false"}
                aria-controls={creating() ? "host-create-space-panel" : undefined}
                onClick={toggleCreate}
              >
                {t("console.create.title")}
              </button>
            </Show>
          </div>
        </div>
        <Show when={props.state.emailVerification && props.state.account?.email_verified === false}>
          <section
            class="host__verify"
            aria-labelledby="host-verify-title"
            aria-busy={props.state.busy ? "true" : "false"}
          >
            <div class="host__verify-head">
              <div class="host__verify-copy">
                <h2 id="host-verify-title">{t("console.verify.title")}</h2>
                <p class="host__muted">
                  {props.state.initialCreditEnabled
                    ? t("console.verify.hint_credit")
                    : t("console.verify.hint")}
                </p>
              </div>
              <Show when={!props.state.emailCodeSent}>
                <button
                  class="btn btn--primary"
                  type="button"
                  onClick={() => void requestEmailCode()}
                  disabled={props.state.busy || cooldown.active()}
                >
                  {props.state.emailCodeBusy === "request"
                    ? t("console.verify.sending")
                    : verifyLabel("send")}
                </button>
              </Show>
            </div>
            <Show when={props.state.emailCodeSent}>
              <form
                id="host-verify-form"
                class="host__verify-form"
                onSubmit={props.actions.verifyEmail}
                aria-busy={props.state.busy ? "true" : "false"}
              >
                <p class="host__muted host__verify-sent" role="status">
                  {t("console.verify.sent", { email: props.state.account?.email ?? "" })}
                </p>
                <label class="field host__verify-code" for="host-verify-code">
                  <span class="field__label">{t("console.verify.code")}</span>
                  <input
                    id="host-verify-code"
                    ref={(element) => {
                      props.refs.setEmailCodeInput(element);
                    }}
                    class="input host__code"
                    type="text"
                    inputmode="numeric"
                    pattern="[0-9]{6}"
                    maxlength={6}
                    value={props.state.emailCode}
                    onInput={(event) => {
                      props.actions.setEmailCode(
                        event.currentTarget.value.replace(/\D/g, "").slice(0, 6),
                      );
                      props.actions.setEmailVerificationError(null);
                    }}
                    autocomplete="one-time-code"
                    autocapitalize="off"
                    spellcheck={false}
                    aria-describedby="host-verify-code-hint"
                    disabled={props.state.busy}
                    required
                  />
                  <span id="host-verify-code-hint" class="field__hint">
                    {t("console.verify.code_hint")}
                  </span>
                </label>
                <div class="host__verify-actions">
                  <button class="btn btn--primary" type="submit" disabled={props.state.busy}>
                    {props.state.emailCodeBusy === "verify"
                      ? t("console.verify.verifying")
                      : t("console.verify.action")}
                  </button>
                  <button
                    class="btn btn--quiet"
                    type="button"
                    onClick={() => void requestEmailCode()}
                    disabled={props.state.busy || cooldown.active()}
                  >
                    {props.state.emailCodeBusy === "request"
                      ? t("console.verify.sending")
                      : verifyLabel("resend")}
                  </button>
                </div>
              </form>
            </Show>
            <Show when={props.state.emailVerificationError}>
              <p class="host__verify-error" role="alert">
                {props.state.emailVerificationError}
              </p>
            </Show>
          </section>
        </Show>
        <Show when={creating()}>
          <section
            id="host-create-space-panel"
            class="host__card host__create"
            aria-labelledby="host-create-space-title"
          >
            <div class="host__section-head">
              <h2 id="host-create-space-title">{t("console.create.title")}</h2>
              <Show when={props.state.spaces.length > 0}>
                <button
                  class="btn btn--quiet"
                  type="button"
                  onClick={() => closeCreate(createTrigger)}
                >
                  {t("common.cancel")}
                </button>
              </Show>
            </div>
            <p class="host__muted">{t("console.create.hint")}</p>
            <form onSubmit={(event) => void submitCreate(event)}>
              <label class="field">
                <span class="field__label">{t("console.create.name")}</span>
                <input
                  ref={(element) => {
                    createNameInput = element;
                  }}
                  class="input"
                  value={props.state.spaceName}
                  onInput={(event) => props.actions.setSpaceName(event.currentTarget.value)}
                  placeholder={t("console.create.name_hint")}
                  required
                />
              </label>
              <label class="field">
                <span class="field__label">{t("console.create.address")}</span>
                <input
                  class="input"
                  value={props.state.spaceAddress}
                  onInput={(event) => props.actions.setSpaceAddress(event.currentTarget.value)}
                  placeholder={t("console.create.address_hint")}
                  pattern="[a-z0-9][a-z0-9-]*[a-z0-9]"
                />
              </label>
              <button class="btn btn--primary" type="submit" disabled={props.state.busy}>
                {props.state.busy ? t("console.working") : t("console.create.action")}
              </button>
            </form>
          </section>
        </Show>

        <Show
          when={props.state.spaces.length > 0}
          fallback={
            <p class="host__muted">
              {props.state.canCreate && quota() === 0
                ? t("console.spaces.emptyJoin")
                : t("console.spaces.empty")}
            </p>
          }
        >
          <ul class="host__spaces">
            <For each={props.state.spaces}>
              {(space) => (
                <li class="host__space">
                  <div class="host__space-main">
                    <strong>{space.name}</strong>
                    <span class="host__address">
                      {props.state.singleOrigin
                        ? (() => {
                            try {
                              return new URL(props.origin).host;
                            } catch {
                              return space.address;
                            }
                          })()
                        : `${space.address}.${props.domain}`}
                    </span>
                    <Show when={space.status !== "active"}>
                      <span class="host__badge badge">{t("console.spaces.paused")}</span>
                    </Show>
                  </div>
                  <div class="host__space-actions">
                    <Show when={!props.actions.ownsSpace(space)}>
                      <span class="host__badge badge">
                        {space.role === "admin"
                          ? t("console.space_invite.role.admin")
                          : t("console.space_invite.role.member")}
                      </span>
                      <button
                        class="btn btn--quiet"
                        type="button"
                        onClick={(event) =>
                          props.actions.requestLeaveSpace(space, event.currentTarget)
                        }
                        disabled={props.state.busy}
                        aria-label={t("console.space_leave.aria", { name: space.name })}
                      >
                        {t("console.space_leave.action")}
                      </button>
                    </Show>
                    <Show when={spaceMenuItems(space).length > 0}>
                      <ActionMenu
                        label={t("notify.rowMenu", { name: space.name })}
                        disabled={props.state.busy}
                        onTrigger={(element) => menuTriggers.set(space.id, element)}
                        items={spaceMenuItems(space)}
                      />
                    </Show>
                    <button
                      class="btn btn--quiet"
                      type="button"
                      onClick={() => props.actions.openSettings(space)}
                      disabled={props.state.busy || space.status !== "active"}
                    >
                      {t("console.spaces.settings")}
                    </button>
                    <button
                      class="btn btn--primary"
                      type="button"
                      onClick={() => props.actions.open(space)}
                      disabled={props.state.busy || space.status !== "active"}
                    >
                      {t("console.spaces.open")}
                    </button>
                  </div>
                </li>
              )}
            </For>
          </ul>
        </Show>
        <Show when={!canCreate() && createNote() !== null}>
          <p class="host__muted">{createNote()}</p>
        </Show>
      </section>
    </>
  );
}
