//! The signed-in Host home: email verification, Space cards, joining another
//! Space, and creation.

import type { JSX } from "@solidjs/web";
import { createSignal, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { readInvitationLink } from "@/shared/lib/domain";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import type { Account, CreatedSpaceInvitation, Space } from "../model/hostTypes";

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
  /** From HostApp's generatedSpaceInvitation signal. */
  generatedSpaceInvitation: (CreatedSpaceInvitation & { spaceName: string }) | null;
  /** From HostApp's generatingSpaceInvitation signal. */
  generatingSpaceInvitation: string | null;
  /** From HostApp's spaceInvitationCopied signal. */
  spaceInvitationCopied: boolean;
  /** From HostApp's configured email-verification flag. */
  emailVerification: boolean;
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
  /** From HostApp's managesSpace predicate. */
  managesSpace: (space: Space) => boolean;
  /** From HostApp's create handler. */
  create: (event: SubmitEvent) => void;
  /** From HostApp's rename handler. */
  rename: (space: Space) => void;
  /** From HostApp's submitRename handler. */
  submitRename: (event: SubmitEvent, space: Space) => void;
  /** From HostApp's requestEmailCode handler. */
  requestEmailCode: () => void;
  /** From HostApp's verifyEmail handler. */
  verifyEmail: (event: SubmitEvent) => void;
  /** From HostApp's requestDeleteSpace handler. */
  requestDeleteSpace: (space: Space, trigger: HTMLButtonElement) => void;
  /** From HostApp's requestLeaveSpace handler. */
  requestLeaveSpace: (space: Space, trigger: HTMLButtonElement) => void;
  /** From HostApp's requestSpaceMembers handler. */
  requestSpaceMembers: (space: Space, trigger: HTMLButtonElement) => void;
  /** From HostApp's requestSpaceInvitations handler. */
  requestSpaceInvitations: (space: Space, trigger: HTMLButtonElement) => void;
  /** From HostApp's generateSpaceInvitation handler. */
  generateSpaceInvitation: (space: Space, event: MouseEvent) => void;
  /** From HostApp's copySpaceInvitation handler. */
  copySpaceInvitation: () => Promise<void>;
  /** From HostApp's dismissSpaceInvitation handler. */
  dismissSpaceInvitation: () => void;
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
  /** From HostApp's operatorRefs.spaceInviteUrl assignment. */
  setSpaceInviteUrl: (element: HTMLInputElement) => void;
}

export interface SpacesHomeProps {
  /** Property getters preserve Solid's original per-read reactivity. */
  state: SpacesHomeState;
  /** Callbacks keep their original identities and invocation timing. */
  actions: SpacesHomeActions;
  /** The three focus and selection refs owned by HostApp. */
  refs: SpacesHomeRefs;
  /** The Operator invitation slot supplied by HostApp. */
  invitationControls: () => JSX.Element;
  /** From HostApp's configured deployment domain. */
  domain: string;
  /** From HostApp's deployment origin, which an invitation must belong to. */
  origin: string;
}

export default function SpacesHome(props: SpacesHomeProps) {
  const menuTriggers = new Map<string, HTMLButtonElement>();
  const [joinDraft, setJoinDraft] = createSignal("");
  const [joinError, setJoinError] = createSignal<string | null>(null);

  // A quota names how many Spaces the Account may own in all, so a full quota
  // is the count already owned. The create form appears only when a create can
  // succeed; the two refused states say why in one quiet line.
  const quota = () => props.state.account?.space_quota ?? 0;
  const canCreate = () => quota() > 0 && props.state.ownedSpaceCount < quota();
  const createNote = () =>
    quota() === 0
      ? t("host.spaces.quotaZero")
      : t("host.spaces.quotaFull", {
          used: props.state.ownedSpaceCount,
          total: quota(),
        });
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

  // A Member has no administration action; the row then shows only Open and
  // Leave rather than an ellipsis that opens an empty menu.
  function spaceMenuItems(space: Space): ActionMenuItem[] {
    const items: ActionMenuItem[] = [];
    if (props.actions.managesSpace(space)) {
      items.push(
        {
          label: t("host.space_members.action"),
          ariaLabel: t("host.space_members.aria", { name: space.name }),
          disabled: props.state.busy,
          onSelect: () => {
            const trigger = menuTriggers.get(space.id);
            if (trigger) props.actions.requestSpaceMembers(space, trigger);
          },
        },
        {
          label: t("host.space_invitations.action"),
          ariaLabel: t("host.space_invitations.aria", { name: space.name }),
          disabled: props.state.busy,
          onSelect: () => {
            const trigger = menuTriggers.get(space.id);
            if (trigger) props.actions.requestSpaceInvitations(space, trigger);
          },
        },
      );
    }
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
        <div class="host__section-head">
          <h1
            ref={(element) => {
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
        <Show when={props.state.emailVerification && props.state.account?.email_verified === false}>
          <section
            class="host__verify"
            aria-labelledby="host-verify-title"
            aria-busy={props.state.busy ? "true" : "false"}
          >
            <div class="host__verify-head">
              <div class="host__verify-copy">
                <h2 id="host-verify-title">{t("host.verify.title")}</h2>
                <p class="host__muted">{t("host.verify.hint")}</p>
              </div>
              <Show when={!props.state.emailCodeSent}>
                <button
                  class="btn btn--primary"
                  type="button"
                  onClick={props.actions.requestEmailCode}
                  disabled={props.state.busy}
                >
                  {props.state.emailCodeBusy === "request"
                    ? t("host.verify.sending")
                    : t("host.verify.send")}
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
                    onClick={props.actions.requestEmailCode}
                    disabled={props.state.busy}
                  >
                    {props.state.emailCodeBusy === "request"
                      ? t("host.verify.sending")
                      : t("host.verify.resend")}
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
                        <Show when={props.actions.managesSpace(space)}>
                          <button
                            class="btn btn--quiet"
                            type="button"
                            onClick={(event) => props.actions.generateSpaceInvitation(space, event)}
                            disabled={props.state.busy || space.status !== "active"}
                            aria-label={t("host.space_invite.invite_aria", {
                              name: space.name,
                            })}
                          >
                            {props.state.generatingSpaceInvitation === space.id
                              ? t("host.space_invite.generating")
                              : t("host.space_invite.invite")}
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
                      <button class="btn btn--primary" type="submit" disabled={props.state.busy}>
                        {t("host.spaces.rename_action")}
                      </button>
                      <button
                        class="btn btn--quiet"
                        type="button"
                        onClick={() => props.actions.setRenaming(null)}
                      >
                        {t("common.cancel")}
                      </button>
                    </form>
                  </Show>
                </li>
              )}
            </For>
          </ul>
        </Show>
        <Show when={props.state.generatedSpaceInvitation}>
          {(generated) => (
            <section class="host__space-invite-link" aria-labelledby="host-space-invite-link-title">
              <div class="host__space-invite-link-head">
                <div>
                  <h2 id="host-space-invite-link-title">{t("host.space_invite.link_title")}</h2>
                  <p class="host__muted">
                    {t("host.space_invite.link_hint", {
                      space: generated().spaceName,
                    })}
                  </p>
                </div>
                <button
                  class="btn btn--quiet"
                  type="button"
                  onClick={props.actions.dismissSpaceInvitation}
                  disabled={props.state.busy}
                >
                  {t("host.space_invite.done")}
                </button>
              </div>
              <label class="field">
                <span class="field__label">{t("host.space_invite.link")}</span>
                <input
                  ref={(element) => {
                    props.refs.setSpaceInviteUrl(element);
                  }}
                  class="input host__space-invite-url mono"
                  readonly
                  value={generated().url}
                  onFocus={(event) => event.currentTarget.select()}
                  spellcheck={false}
                />
              </label>
              <p class="host__muted">{t("host.space_invite.once")}</p>
              <div class="host__space-invite-link-actions">
                <button
                  class="btn btn--primary"
                  type="button"
                  onClick={() => void props.actions.copySpaceInvitation()}
                  disabled={props.state.busy}
                >
                  {props.state.spaceInvitationCopied
                    ? t("host.space_invite.copied")
                    : t("host.space_invite.copy")}
                </button>
              </div>
            </section>
          )}
        </Show>
      </section>

      <section class="host__card host__join-space" aria-labelledby="host-join-space-title">
        <h2 id="host-join-space-title">{t("host.spaces.joinTitle")}</h2>
        <p class="host__muted">{t("host.spaces.joinHint")}</p>
        <form class="host__join-form" onSubmit={join}>
          <label class="field">
            <span class="field__label">{t("host.spaces.joinLabel")}</span>
            <input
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

      <Show
        when={canCreate()}
        fallback={
          <section class="host__card host__create">
            <h2>{t("host.create.title")}</h2>
            <p class="host__muted">{createNote()}</p>
          </section>
        }
      >
        <section class="host__card host__create">
          <h2>{t("host.create.title")}</h2>
          <p class="host__muted">{t("host.create.hint")}</p>
          <form onSubmit={props.actions.create}>
            <label class="field">
              <span class="field__label">{t("host.create.name")}</span>
              <input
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

      <Show when={props.state.account?.is_operator}>
        <section class="host__section host__operator" aria-labelledby="host-operator-title">
          <div class="host__section-head">
            <h2 id="host-operator-title">{t("host.operator.title")}</h2>
            <a class="btn btn--quiet" href="/admin">
              {t("host.admin.title")}
            </a>
          </div>
          <p class="host__muted">{t("host.operator.hint")}</p>
          {props.invitationControls()}
        </section>
      </Show>
    </>
  );
}
