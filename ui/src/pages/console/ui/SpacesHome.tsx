//! The Console's Your Spaces section: email verification, Space cards, and
//! creation. Joining another Space lives in Invitations.

import { createEffect, createSignal, For, Show } from "solid-js";
import { createResendCooldown } from "@/shared/authentication";
import { t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/interaction";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input } from "@/shared/ui/Field";
import type { Account, Space } from "../model/hostTypes";

export interface SpacesHomeState {
  /** From ConsoleApp's Account accessor. */
  account: Account | null;
  /** From ConsoleApp's spaces signal. */
  spaces: Space[];
  /** Whether the current Account's Space list has completed a successful read. */
  spacesLoaded: boolean;
  /** From ConsoleApp's ownedSpaceCount accessor. */
  ownedSpaceCount: number;
  /** From ConsoleApp's busy signal. */
  busy: boolean;
  /** Space currently being handed off to, if any. */
  openingSpaceId?: string | null;
  /** True while a cross-origin Space handoff navigation is in flight. */
  navigating?: boolean;
  /** Whether the Deployment offers creating a Space at all. */
  canCreate: boolean;
  /** Whether one origin serves both the Control Plane and its one Space. */
  singleOrigin: boolean;
  /** Verified default address suggested by the Control Plane for a first Space. */
  suggestedAddress?: string | null;
  /** Whether the Console is showing the focused first-Space welcome card. */
  firstSpaceFocus?: boolean;
  /** Whether this Deployment lets the Account open the Invitations section. */
  canJoinInvitations?: boolean;
  /** Pending received Space invitations awaiting this Account's answer. */
  pendingInvitationsCount?: number;
  /** From ConsoleApp's spaceName signal. */
  spaceName: string;
  /** From ConsoleApp's spaceAddress signal. */
  spaceAddress: string;
  /** The current inline address error, including a Control Plane refusal. */
  spaceAddressError: string | null;
  /** Whether the signed-in Operator may assign a custom HTTPS domain on create. */
  canSetCustomDomain?: boolean;
  /** From ConsoleApp's spaceCustomHost signal. */
  spaceCustomHost?: string;
  /** The current inline custom domain error, including a Control Plane refusal. */
  spaceCustomHostError?: string | null;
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
  /** From ConsoleApp's setSpaceCustomHost signal setter. */
  setSpaceCustomHost?: (value: string) => void;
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
  /** Opens the Console's Invitations section. */
  openInvitations?: () => void;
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
  const [nameEdited, setNameEdited] = createSignal(false);
  const [editingAddress, setEditingAddress] = createSignal(false);
  const cooldown = createResendCooldown(60);
  let headingElement: HTMLHeadingElement | undefined;
  let createTrigger: HTMLButtonElement | undefined;
  let emptyCreateTrigger: HTMLButtonElement | undefined;
  let createNameInput: HTMLInputElement | undefined;
  let createAddressInput: HTMLInputElement | undefined;

  // A quota names how many Spaces the Account may own in all, so a full quota
  // is the count already owned. The Deployment's own capability decides whether
  // creation is offered; the quota then decides whether it can succeed now.
  const quota = () => props.state.account?.space_quota ?? 0;
  const canCreate = () =>
    props.state.canCreate && quota() > 0 && props.state.ownedSpaceCount < quota();
  const firstSpace = () =>
    props.state.spacesLoaded &&
    props.state.spaces.length === 0 &&
    canCreate() &&
    !props.state.singleOrigin;
  const focusedWelcome = () => firstSpace() && props.state.firstSpaceFocus === true;
  const showAddressFields = () =>
    !firstSpace() ||
    editingAddress() ||
    props.state.spaceAddress !== "" ||
    props.state.spaceAddressError !== null ||
    (props.state.canSetCustomDomain === true && (props.state.spaceCustomHost ?? "") !== "") ||
    (props.state.spaceCustomHostError ?? null) !== null;
  const suggestedHost = () => {
    const address = props.state.suggestedAddress?.trim() ?? "";
    if (address === "" || props.domain === "") return "";
    try {
      const origin = new URL(props.origin);
      return `${address}.${props.domain}${origin.port ? `:${origin.port}` : ""}`;
    } catch {
      return `${address}.${props.domain}`;
    }
  };
  const showInvitationsAction = () =>
    props.state.canJoinInvitations === true && props.actions.openInvitations !== undefined;
  const createNote = () =>
    props.state.canCreate
      ? quota() === 0
        ? showInvitationsAction()
          ? null
          : t("console.spaces.quotaZero")
        : props.state.spaces.length === 0
          ? t("console.spaces.quotaFull", {
              used: props.state.ownedSpaceCount,
              total: quota(),
            })
          : null
      : null;

  // A long display name must not prefill a Space name past the server's
  // 64-character limit. Count Unicode scalars the way the server does.
  const prefilledName = (displayName: string): string => {
    const full = t("console.create.prefilled_name", { name: displayName });
    const suffixLength = full.length - displayName.length;
    const characters = Array.from(displayName);
    const room = Math.max(0, 64 - suffixLength);
    return room >= characters.length
      ? full
      : t("console.create.prefilled_name", { name: characters.slice(0, room).join("") });
  };

  // The list can finish after the Account's name is known. Prefill only an
  // untouched draft; a user's edit always wins over later reactive updates.
  createEffect(
    () => {
      if (!firstSpace() || nameEdited()) return null;
      const displayName = props.state.account?.display_name?.trim();
      if (!displayName || props.state.spaceName !== "") return null;
      return {
        prefilled: prefilledName(displayName),
        setSpaceName: props.actions.setSpaceName,
      };
    },
    (prefilled) => {
      if (prefilled !== null) prefilled.setSpaceName(prefilled.prefilled);
    },
  );

  let closeCreateAfterNavigation = false;

  function closeCreate(restoreTo?: HTMLButtonElement) {
    closeCreateAfterNavigation = false;
    setCreating(false);
    queueMicrotask(() => {
      const target = [restoreTo, emptyCreateTrigger, createTrigger].find(
        (candidate): candidate is HTMLButtonElement => candidate?.isConnected === true,
      );
      target?.focus();
    });
  }

  function toggleCreate() {
    if (creating()) {
      closeCreate(createTrigger);
      return;
    }
    setCreating(true);
    queueMicrotask(() => createNameInput?.focus());
  }

  createEffect(
    () => (creating() && !firstSpace() ? "create" : null),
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

  createEffect(
    () => props.state.navigating === true,
    (isNavigating) => {
      if (!isNavigating && closeCreateAfterNavigation) {
        closeCreateAfterNavigation = false;
        setCreating(false);
        setNameEdited(false);
        setEditingAddress(false);
        queueMicrotask(() => headingElement?.focus());
      }
    },
  );

  async function submitCreate(event: SubmitEvent) {
    if (await props.actions.create(event)) {
      if (props.state.navigating) {
        closeCreateAfterNavigation = true;
        return;
      }
      setCreating(false);
      setNameEdited(false);
      setEditingAddress(false);
      queueMicrotask(() => headingElement?.focus());
    }
  }

  const hostOf = (url: string | undefined, fallback: string): string => {
    if (!url) return fallback;
    try {
      return new URL(url).host;
    } catch {
      return fallback;
    }
  };

  const addressPreview = () => {
    const customHost = props.state.canSetCustomDomain
      ? (props.state.spaceCustomHost ?? "").trim().toLowerCase()
      : "";
    if (customHost !== "") {
      try {
        const origin = new URL(props.origin);
        return `${origin.protocol}//${customHost}${origin.port ? `:${origin.port}` : ""}`;
      } catch {
        return `https://${customHost}`;
      }
    }
    const address = props.state.spaceAddress;
    if (address === "" || props.domain === "") return "";
    try {
      const origin = new URL(props.origin);
      return `${origin.protocol}//${address}.${props.domain}${origin.port ? `:${origin.port}` : ""}`;
    } catch {
      return `https://${address}.${props.domain}`;
    }
  };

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
    <section class="host__section">
      <Show when={!focusedWelcome()}>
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
            <Show when={canCreate() && props.state.spaces.length > 0}>
              <Button
                variant="quiet"
                ref={(element) => {
                  createTrigger = element;
                }}
                ariaExpanded={creating()}
                ariaControls={creating() ? "host-create-space-panel" : undefined}
                onClick={toggleCreate}
              >
                {t("console.create.title")}
              </Button>
            </Show>
          </div>
        </div>
      </Show>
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
              <Button
                variant={firstSpace() ? "quiet" : "primary"}
                onClick={() => void requestEmailCode()}
                disabled={props.state.busy || cooldown.active()}
              >
                {props.state.emailCodeBusy === "request"
                  ? t("console.verify.sending")
                  : verifyLabel("send")}
              </Button>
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
              <Field
                label={t("console.verify.code")}
                class="host__verify-code"
                forId="host-verify-code"
                hintId="host-verify-code-hint"
                hint={t("console.verify.code_hint")}
              >
                <Input
                  id="host-verify-code"
                  ref={(element) => {
                    props.refs.setEmailCodeInput(element);
                  }}
                  class="host__code"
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
                  disabled={props.state.busy}
                  required
                />
              </Field>
              <div class="host__verify-actions">
                <Button
                  variant={firstSpace() ? "quiet" : "primary"}
                  type="submit"
                  disabled={props.state.busy}
                >
                  {props.state.emailCodeBusy === "verify"
                    ? t("console.verify.verifying")
                    : t("console.verify.action")}
                </Button>
                <Button
                  variant="quiet"
                  onClick={() => void requestEmailCode()}
                  disabled={props.state.busy || cooldown.active()}
                >
                  {props.state.emailCodeBusy === "request"
                    ? t("console.verify.sending")
                    : verifyLabel("resend")}
                </Button>
              </div>
            </form>
          </Show>
          <Show when={props.state.emailVerificationError}>
            <Banner tone="error" class="host__verify-error">
              {props.state.emailVerificationError}
            </Banner>
          </Show>
        </section>
      </Show>
      <Show when={firstSpace() || creating()}>
        <section
          id="host-create-space-panel"
          class="host__card host__create"
          aria-labelledby="host-create-space-title"
        >
          <div class="host__section-head">
            <Show
              when={focusedWelcome()}
              fallback={<h2 id="host-create-space-title">{t("console.create.title")}</h2>}
            >
              <h1
                id="host-create-space-title"
                ref={(element) => {
                  headingElement = element;
                  props.refs.setSpacesHeading(element);
                }}
                tabindex="-1"
              >
                {t("console.create.welcome_title")}
              </h1>
            </Show>
            <Show when={!firstSpace()}>
              <Button variant="quiet" onClick={() => closeCreate(createTrigger)}>
                {t("common.cancel")}
              </Button>
            </Show>
          </div>
          <p class="host__muted">
            {firstSpace() ? t("console.create.welcome_hint") : t("console.create.hint")}
          </p>
          <form
            onSubmit={(event) => void submitCreate(event)}
            aria-busy={props.state.busy ? "true" : "false"}
          >
            <Field label={t("console.create.name")}>
              <Input
                ref={(element) => {
                  createNameInput = element;
                }}
                value={props.state.spaceName}
                onInput={(event) => {
                  setNameEdited(true);
                  props.actions.setSpaceName(event.currentTarget.value);
                }}
                placeholder={t("console.create.name_hint")}
                maxlength={64}
                required
              />
            </Field>
            <Show
              when={showAddressFields()}
              fallback={
                <div class="host__address-summary">
                  <div class="host__address-summary-copy">
                    <span class="host__address-summary-label">{t("console.create.url_label")}</span>
                    <span class="host__address-summary-host mono">
                      {suggestedHost() || t("console.create.url_auto")}
                    </span>
                  </div>
                  <Button
                    variant="quiet"
                    size="sm"
                    type="button"
                    disabled={props.state.busy}
                    onClick={() => {
                      if (props.state.spaceAddress === "" && props.state.suggestedAddress) {
                        props.actions.setSpaceAddress(props.state.suggestedAddress);
                      }
                      setEditingAddress(true);
                      queueMicrotask(() => createAddressInput?.focus());
                    }}
                  >
                    {t("console.create.url_edit")}
                  </Button>
                </div>
              }
            >
              <Field
                label={t("console.create.address")}
                hint={props.state.spaceAddressError ?? t("console.create.address_hint")}
                hintWarn={props.state.spaceAddressError !== null}
              >
                <div
                  class={
                    props.state.spaceAddressError === null
                      ? "host__address-field"
                      : "host__address-field host__address-field--invalid"
                  }
                >
                  <Input
                    ref={(element) => {
                      createAddressInput = element;
                    }}
                    class="host__address-input mono"
                    value={props.state.spaceAddress}
                    onInput={(event) => props.actions.setSpaceAddress(event.currentTarget.value)}
                    placeholder={
                      props.state.suggestedAddress || t("console.create.address_placeholder")
                    }
                    autocomplete="off"
                    autocapitalize="off"
                    spellcheck={false}
                    ariaInvalid={props.state.spaceAddressError !== null}
                  />
                  <span class="host__address-domain mono">.{props.domain}</span>
                </div>
                <Show when={addressPreview()}>
                  {(preview) => (
                    <p class="host__address-preview mono" aria-hidden="true">
                      {preview()}
                    </p>
                  )}
                </Show>
              </Field>
              <Show when={props.state.canSetCustomDomain === true}>
                <Field
                  label={t("console.create.custom_domain")}
                  hint={props.state.spaceCustomHostError ?? t("console.create.custom_domain_hint")}
                  hintWarn={(props.state.spaceCustomHostError ?? null) !== null}
                >
                  <Input
                    class="mono"
                    value={props.state.spaceCustomHost ?? ""}
                    onInput={(event) =>
                      props.actions.setSpaceCustomHost?.(event.currentTarget.value)
                    }
                    placeholder={t("console.create.custom_domain_placeholder")}
                    autocomplete="off"
                    autocapitalize="off"
                    spellcheck={false}
                    ariaInvalid={(props.state.spaceCustomHostError ?? null) !== null}
                  />
                </Field>
              </Show>
            </Show>
            <Button
              variant="primary"
              type="submit"
              loading={props.state.busy || props.state.navigating === true}
              disabled={props.state.busy || props.state.navigating === true}
            >
              {props.state.busy || props.state.navigating === true
                ? t("console.working")
                : firstSpace()
                  ? t("console.create.start")
                  : t("console.create.action")}
            </Button>
          </form>
        </section>
        <Show when={focusedWelcome() && showInvitationsAction()}>
          <p class="host__create-alt host__muted">
            <Show
              when={(props.state.pendingInvitationsCount ?? 0) > 0}
              fallback={
                <>
                  <span>{t("console.create.join_prompt")}</span>
                  <Button
                    variant="link"
                    type="button"
                    onClick={() => props.actions.openInvitations?.()}
                  >
                    {t("console.create.join_action")}
                  </Button>
                </>
              }
            >
              <span>
                {t(
                  props.state.pendingInvitationsCount === 1
                    ? "console.create.pending_invite_one"
                    : "console.create.pending_invite_many",
                  { count: props.state.pendingInvitationsCount ?? 0 },
                )}
              </span>
              <Button
                variant="link"
                type="button"
                onClick={() => props.actions.openInvitations?.()}
              >
                {t("console.create.pending_invite_action")}
              </Button>
            </Show>
          </p>
        </Show>
      </Show>

      <Show when={props.state.spaces.length > 0}>
        <ul class="host__spaces">
          <For each={props.state.spaces}>
            {(space) => (
              <li class="host__space">
                <div class="host__space-main">
                  <Show when={space.status === "active"} fallback={<strong>{space.name}</strong>}>
                    <button
                      type="button"
                      class="host__space-open-title"
                      disabled={props.state.busy || props.state.navigating === true}
                      onClick={() => props.actions.open(space)}
                    >
                      <strong>{space.name}</strong>
                    </button>
                  </Show>
                  <span class="host__address">
                    {props.state.singleOrigin
                      ? hostOf(props.origin, space.address)
                      : hostOf(space.url, `${space.address}.${props.domain}`)}
                  </span>
                  <Show when={space.status !== "active"}>
                    <Badge class="host__badge" tone="warning">
                      {t("console.spaces.paused")}
                    </Badge>
                  </Show>
                </div>
                <div class="host__space-actions">
                  <Show when={!props.actions.ownsSpace(space)}>
                    <Badge class="host__badge" tone="subtle">
                      {space.role === "admin"
                        ? t("console.space_invite.role.admin")
                        : t("console.space_invite.role.member")}
                    </Badge>
                    <Button
                      variant="quiet"
                      onClick={(event) =>
                        props.actions.requestLeaveSpace(space, event.currentTarget)
                      }
                      disabled={props.state.busy || props.state.navigating === true}
                      ariaLabel={t("console.space_leave.aria", { name: space.name })}
                    >
                      {t("console.space_leave.action")}
                    </Button>
                  </Show>
                  <Button
                    variant="quiet"
                    onClick={() => props.actions.openSettings(space)}
                    disabled={
                      props.state.busy ||
                      props.state.navigating === true ||
                      space.status !== "active"
                    }
                  >
                    {t("console.spaces.settings")}
                  </Button>
                  <Button
                    variant="primary"
                    loading={props.state.openingSpaceId === space.id}
                    onClick={() => props.actions.open(space)}
                    disabled={
                      props.state.busy ||
                      props.state.navigating === true ||
                      space.status !== "active"
                    }
                  >
                    {props.state.openingSpaceId === space.id
                      ? t("console.working")
                      : t("console.spaces.open")}
                  </Button>
                  <Show when={spaceMenuItems(space).length > 0}>
                    <ActionMenu
                      label={t("notify.rowMenu", { name: space.name })}
                      actionSize="md"
                      disabled={props.state.busy || props.state.navigating === true}
                      onTrigger={(element) => menuTriggers.set(space.id, element)}
                      items={spaceMenuItems(space)}
                    />
                  </Show>
                </div>
              </li>
            )}
          </For>
        </ul>
      </Show>
      <Show when={props.state.spacesLoaded && props.state.spaces.length === 0 && !firstSpace()}>
        <EmptyState
          align="start"
          size="sm"
          title={
            props.state.canCreate && quota() === 0
              ? t("console.spaces.emptyJoin")
              : t("console.spaces.empty")
          }
          action={
            <>
              <Show when={!firstSpace() && canCreate() && !creating()}>
                <Button
                  variant="primary"
                  ref={(element) => {
                    emptyCreateTrigger = element;
                  }}
                  onClick={toggleCreate}
                >
                  {t("console.create.title")}
                </Button>
              </Show>
              <Show when={props.state.canCreate && quota() === 0 && showInvitationsAction()}>
                <Button
                  variant="primary"
                  type="button"
                  onClick={() => props.actions.openInvitations?.()}
                >
                  {t("console.spaces.openInvitations")}
                </Button>
              </Show>
            </>
          }
        />
      </Show>
      <Show when={props.state.spacesLoaded && !canCreate() && createNote() !== null}>
        <p class="host__muted">{createNote()}</p>
      </Show>
    </section>
  );
}
