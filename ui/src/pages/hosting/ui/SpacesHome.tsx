//! The signed-in Host home: email verification, Space cards, joining another
//! Space, and creation.

import { createEffect, createSignal, For, Show } from "solid-js";
import { createResendCooldown } from "@/shared/authentication";
import { t } from "@/shared/i18n";
import { readInvitationLink } from "@/shared/lib/domain";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import type { Account, Space } from "../model/hostTypes";

export interface SpacesHomeState {
  /** From HostApp's Account accessor. */
  account: Account | null;
  /** From HostApp's spaces signal. */
  spaces: Space[];
  /** From HostApp's ownedSpaceCount accessor. */
  ownedSpaceCount: number;
  /** From HostApp's busy signal. */
  busy: boolean;
  /** From HostApp's spaceName signal. */
  spaceName: string;
  /** From HostApp's spaceAddress signal. */
  spaceAddress: string;
  /** From HostApp's renaming signal. */
  renaming: string | null;
  /** From HostApp's renameTo signal. */
  renameTo: string;
  /** From HostApp's configured email-verification flag. */
  emailVerification: boolean;
  /** Whether a verified email unlocks the Deployment's one-time credit. */
  initialCreditEnabled: boolean;
  /** From HostApp's emailCode signal. */
  emailCode: string;
  /** From HostApp's emailCodeSent signal. */
  emailCodeSent: boolean;
  /** From HostApp's emailCodeBusy signal. */
  emailCodeBusy: "request" | "verify" | null;
  /** From HostApp's emailVerificationError signal. */
  emailVerificationError: string | null;
}

export interface SpacesHomeActions {
  /** From HostApp's setSpaceName signal setter. */
  setSpaceName: (value: string) => void;
  /** From HostApp's setSpaceAddress signal setter. */
  setSpaceAddress: (value: string) => void;
  /** From HostApp's setRenaming signal setter. */
  setRenaming: (value: string | null) => void;
  /** From HostApp's setRenameTo signal setter. */
  setRenameTo: (value: string) => void;
  /** From HostApp's setEmailCode signal setter. */
  setEmailCode: (value: string) => void;
  /** From HostApp's setEmailVerificationError signal setter. */
  setEmailVerificationError: (message: string | null) => void;
  /** From HostApp's ownsSpace predicate. */
  ownsSpace: (space: Space) => boolean;
  /** From HostApp's create handler. */
  create: (event: SubmitEvent) => Promise<boolean>;
  /** From HostApp's rename handler. */
  rename: (space: Space) => void;
  /** From HostApp's submitRename handler. */
  submitRename: (event: SubmitEvent, space: Space) => void;
  /** From HostApp's requestEmailCode handler. */
  requestEmailCode: () => Promise<boolean>;
  /** From HostApp's verifyEmail handler. */
  verifyEmail: (event: SubmitEvent) => void;
  /** From HostApp's requestDeleteSpace handler. */
  requestDeleteSpace: (space: Space, trigger: HTMLButtonElement) => void;
  /** From HostApp's requestLeaveSpace handler. */
  requestLeaveSpace: (space: Space, trigger: HTMLButtonElement) => void;
  /** From HostApp's open handler. */
  open: (space: Space) => void;
  /** Routes to a checked invitation page without leaving the page. */
  joinInvitation: (url: string) => void;
}

export interface SpacesHomeRefs {
  /** From HostApp's spaceActionRefs.spacesHeading assignment. */
  setSpacesHeading: (element: HTMLHeadingElement) => void;
  /** From HostApp's emailCodeInput assignment. */
  setEmailCodeInput: (element: HTMLInputElement) => void;
}

export interface SpacesHomeProps {
  /** Property getters preserve Solid's original per-read reactivity. */
  state: SpacesHomeState;
  /** Callbacks keep their original identities and invocation timing. */
  actions: SpacesHomeActions;
  /** The focus and selection refs owned by HostApp. */
  refs: SpacesHomeRefs;
  /** From HostApp's configured deployment domain. */
  domain: string;
  /** From HostApp's deployment origin, which an invitation must belong to. */
  origin: string;
}

export default function SpacesHome(props: SpacesHomeProps) {
  const menuTriggers = new Map<string, HTMLButtonElement>();
  const [joinDraft, setJoinDraft] = createSignal("");
  const [joinError, setJoinError] = createSignal<string | null>(null);
  const [panelChoice, setPanelChoice] = createSignal<"join" | "create" | null>(null);
  const cooldown = createResendCooldown(60);
  let headingElement: HTMLHeadingElement | undefined;
  let joinTrigger: HTMLButtonElement | undefined;
  let createTrigger: HTMLButtonElement | undefined;
  let joinInput: HTMLInputElement | undefined;
  let createNameInput: HTMLInputElement | undefined;

  // A quota names how many Spaces the Account may own in all, so a full quota
  // is the count already owned. The create action appears only when a create
  // can succeed; the two refused states say why in one quiet line.
  const quota = () => props.state.account?.space_quota ?? 0;
  const canCreate = () => quota() > 0 && props.state.ownedSpaceCount < quota();
  const openPanel = (): "join" | "create" | null => {
    const choice = panelChoice();
    if (choice === "create") {
      return canCreate() ? "create" : props.state.spaces.length === 0 ? "join" : null;
    }
    if (choice === "join") return "join";
    if (props.state.spaces.length === 0) return canCreate() ? "create" : "join";
    return null;
  };
  const createNote = () =>
    quota() === 0
      ? t("host.spaces.quotaZero")
      : t("host.spaces.quotaFull", {
          used: props.state.ownedSpaceCount,
          total: quota(),
        });

  function closePanel(restoreTo?: HTMLButtonElement) {
    setPanelChoice(null);
    if (restoreTo) queueMicrotask(() => restoreTo.focus());
  }

  function togglePanel(target: "join" | "create") {
    if (openPanel() === target) {
      if (props.state.spaces.length === 0) return;
      closePanel(target === "join" ? joinTrigger : createTrigger);
      return;
    }
    setPanelChoice(target);
    if (target === "join") queueMicrotask(() => joinInput?.focus());
    if (target === "create") queueMicrotask(() => createNameInput?.focus());
  }

  createEffect(
    () => (props.state.spaces.length > 0 ? openPanel() : null),
    (panel) => {
      if (panel === null) return;
      return openShortcutLayer({
        id: `host-${panel}-space-panel`,
        close: () => closePanel(panel === "join" ? joinTrigger : createTrigger),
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
    const label = t(idle === "send" ? "host.verify.send" : "host.verify.resend");
    return cooldown.active() ? `${label} (${cooldown.remaining()}s)` : label;
  };

  async function submitCreate(event: SubmitEvent) {
    if (await props.actions.create(event)) {
      setPanelChoice(null);
      queueMicrotask(() => headingElement?.focus());
    }
  }
  const joinDomain = () => {
    try {
      return new URL(props.origin).host;
    } catch {
      return props.domain;
    }
  };
  // The row and the Space menu share one rule: only this deployment's
  // invitation pages are read, and a refused link says where one comes from.
  function join(event: SubmitEvent) {
    event.preventDefault();
    const link = readInvitationLink(joinDraft(), props.origin);
    if (link === null) {
      setJoinError(t("spaces.join.error", { domain: joinDomain() }));
      return;
    }
    setJoinError(null);
    props.actions.joinInvitation(link.url);
  }

  // Your Spaces lists only opening, renaming, deleting, and leaving a Space:
  // Members and Invitations live in each Space's Settings. A Member therefore
  // sees no administration action and no ellipsis.
  function spaceMenuItems(space: Space): ActionMenuItem[] {
    const items: ActionMenuItem[] = [];
    if (props.actions.ownsSpace(space)) {
      items.push(
        {
          label: t("host.spaces.rename"),
          disabled: props.state.busy || space.status !== "active",
          onSelect: () => props.actions.rename(space),
        },
        {
          label: t("host.space_delete.action"),
          ariaLabel: t("host.space_delete.aria", { name: space.name }),
          danger: true,
          disabled: props.state.busy,
          onSelect: () => {
            const trigger = menuTriggers.get(space.id);
            if (trigger) props.actions.requestDeleteSpace(space, trigger);
          },
        },
      );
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
              {t("host.spaces.title")}
            </h1>
            <span class="host__muted">
              {t("host.spaces.quota", {
                used: props.state.ownedSpaceCount,
                total: props.state.account?.space_quota ?? 0,
              })}
            </span>
          </div>
          <div class="host__spaces-actions">
            <Show when={props.state.account?.is_operator}>
              <a class="btn btn--quiet" href="/admin">
                {t("host.admin.title")}
              </a>
            </Show>
            <button
              ref={(element) => {
                joinTrigger = element;
              }}
              class="btn btn--quiet"
              type="button"
              aria-expanded={openPanel() === "join" ? "true" : "false"}
              aria-controls={openPanel() === "join" ? "host-join-space-panel" : undefined}
              onClick={() => togglePanel("join")}
            >
              {t("host.spaces.joinTitle")}
            </button>
            <Show when={canCreate()}>
              <button
                ref={(element) => {
                  createTrigger = element;
                }}
                class="btn btn--quiet"
                type="button"
                aria-expanded={openPanel() === "create" ? "true" : "false"}
                aria-controls={openPanel() === "create" ? "host-create-space-panel" : undefined}
                onClick={() => togglePanel("create")}
              >
                {t("host.create.title")}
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
                <h2 id="host-verify-title">{t("host.verify.title")}</h2>
                <p class="host__muted">
                  {props.state.initialCreditEnabled
                    ? t("host.verify.hint_credit")
                    : t("host.verify.hint")}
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
                    ? t("host.verify.sending")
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
                  {t("host.verify.sent", { email: props.state.account?.email ?? "" })}
                </p>
                <label class="field host__verify-code" for="host-verify-code">
                  <span class="field__label">{t("host.verify.code")}</span>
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
                    {t("host.verify.code_hint")}
                  </span>
                </label>
                <div class="host__verify-actions">
                  <button class="btn btn--primary" type="submit" disabled={props.state.busy}>
                    {props.state.emailCodeBusy === "verify"
                      ? t("host.verify.verifying")
                      : t("host.verify.action")}
                  </button>
                  <button
                    class="btn btn--quiet"
                    type="button"
                    onClick={() => void requestEmailCode()}
                    disabled={props.state.busy || cooldown.active()}
                  >
                    {props.state.emailCodeBusy === "request"
                      ? t("host.verify.sending")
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
        <Show when={openPanel() === "join"}>
          <section
            id="host-join-space-panel"
            class="host__card host__join-space"
            aria-labelledby="host-join-space-title"
          >
            <div class="host__section-head">
              <h2 id="host-join-space-title">{t("host.spaces.joinTitle")}</h2>
              <Show when={props.state.spaces.length > 0}>
                <button
                  class="btn btn--quiet"
                  type="button"
                  onClick={() => closePanel(joinTrigger)}
                >
                  {t("common.cancel")}
                </button>
              </Show>
            </div>
            <p class="host__muted">{t("host.spaces.joinHint")}</p>
            <form class="host__join-form" onSubmit={join}>
              <label class="field">
                <span class="field__label">{t("host.spaces.joinLabel")}</span>
                <input
                  ref={(element) => {
                    joinInput = element;
                  }}
                  class="input"
                  name="invitation_link"
                  inputmode="url"
                  autocomplete="off"
                  spellcheck={false}
                  placeholder={t("host.spaces.joinPlaceholder")}
                  value={joinDraft()}
                  aria-invalid={joinError() === null ? undefined : "true"}
                  aria-describedby={joinError() === null ? undefined : "host-join-space-error"}
                  onInput={(event) => {
                    setJoinDraft(event.currentTarget.value);
                    setJoinError(null);
                  }}
                />
              </label>
              <button class="btn btn--primary" type="submit" disabled={props.state.busy}>
                {t("host.spaces.joinAction")}
              </button>
            </form>
            <Show when={joinError()}>
              <p class="form__error" id="host-join-space-error" role="alert">
                {joinError()}
              </p>
            </Show>
          </section>
        </Show>

        <Show when={openPanel() === "create"}>
          <section
            id="host-create-space-panel"
            class="host__card host__create"
            aria-labelledby="host-create-space-title"
          >
            <div class="host__section-head">
              <h2 id="host-create-space-title">{t("host.create.title")}</h2>
              <Show when={props.state.spaces.length > 0}>
                <button
                  class="btn btn--quiet"
                  type="button"
                  onClick={() => closePanel(createTrigger)}
                >
                  {t("common.cancel")}
                </button>
              </Show>
            </div>
            <p class="host__muted">{t("host.create.hint")}</p>
            <form onSubmit={(event) => void submitCreate(event)}>
              <label class="field">
                <span class="field__label">{t("host.create.name")}</span>
                <input
                  ref={(element) => {
                    createNameInput = element;
                  }}
                  class="input"
                  value={props.state.spaceName}
                  onInput={(event) => props.actions.setSpaceName(event.currentTarget.value)}
                  placeholder={t("host.create.name_hint")}
                  required
                />
              </label>
              <label class="field">
                <span class="field__label">{t("host.create.address")}</span>
                <input
                  class="input"
                  value={props.state.spaceAddress}
                  onInput={(event) => props.actions.setSpaceAddress(event.currentTarget.value)}
                  placeholder={t("host.create.address_hint")}
                  pattern="[a-z0-9][a-z0-9-]*[a-z0-9]"
                />
              </label>
              <button class="btn btn--primary" type="submit" disabled={props.state.busy}>
                {props.state.busy ? t("host.working") : t("host.create.action")}
              </button>
            </form>
          </section>
        </Show>

        <Show
          when={props.state.spaces.length > 0}
          fallback={
            <p class="host__muted">
              {quota() === 0 ? t("host.spaces.emptyJoin") : t("host.spaces.empty")}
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
                      {space.address}.{props.domain}
                    </span>
                    <Show when={space.status !== "active"}>
                      <span class="host__badge badge">{t("host.spaces.paused")}</span>
                    </Show>
                  </div>
                  <Show
                    when={
                      props.state.renaming === space.id &&
                      props.actions.ownsSpace(space) &&
                      space.status === "active"
                    }
                    fallback={
                      <div class="host__space-actions">
                        <Show when={!props.actions.ownsSpace(space)}>
                          <span class="host__badge badge">
                            {space.role === "admin"
                              ? t("host.space_invite.role.admin")
                              : t("host.space_invite.role.member")}
                          </span>
                          <button
                            class="btn btn--quiet"
                            type="button"
                            onClick={(event) =>
                              props.actions.requestLeaveSpace(space, event.currentTarget)
                            }
                            disabled={props.state.busy}
                            aria-label={t("host.space_leave.aria", { name: space.name })}
                          >
                            {t("host.space_leave.action")}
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
                          class="btn btn--primary"
                          type="button"
                          onClick={() => props.actions.open(space)}
                          disabled={props.state.busy || space.status !== "active"}
                        >
                          {t("host.spaces.open")}
                        </button>
                      </div>
                    }
                  >
                    <form
                      class="host__rename"
                      onSubmit={(event) => props.actions.submitRename(event, space)}
                    >
                      <input
                        class="input"
                        aria-label={t("host.spaces.rename_input", { name: space.name })}
                        value={props.state.renameTo}
                        onInput={(event) => props.actions.setRenameTo(event.currentTarget.value)}
                        required
                      />
                      <button
                        class="btn btn--quiet"
                        type="button"
                        onClick={() => props.actions.setRenaming(null)}
                      >
                        {t("common.cancel")}
                      </button>
                      <button class="btn btn--primary" type="submit" disabled={props.state.busy}>
                        {t("host.spaces.rename_action")}
                      </button>
                    </form>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Show>
        <Show when={!canCreate()}>
          <p class="host__muted">{createNote()}</p>
        </Show>
      </section>
    </>
  );
}
