//! The Console's Invitations section.
//!
//! A Hosted Deployment receives Space invitations from other Spaces in the
//! same Deployment. The Control Plane keeps them in an inbox here, where the
//! Account accepts one into its Space or declines it; a Deployment that also
//! lets an Account join by link keeps that one path beside the inbox.
import { createEffect, createSignal, createUniqueId, For, onCleanup, Show } from "solid-js";
import { hostEndpoints } from "@/generated/endpoints";
import { t } from "@/shared/i18n";
import { readInvitationLink } from "@/shared/lib/domain";
import { messageFor } from "@/shared/lib/errors";
import { browserLocation } from "@/shared/lib/navigation";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input } from "@/shared/ui/Field";
import { LoadingState } from "@/shared/ui/Spinner";
import { call, HostError } from "../model/hostApi";
import { invitationTime } from "../model/hostFormat";
import type {
  AcceptedSpaceInvitationResponse,
  ConsoleCapabilities,
  ReceivedSpaceInvitation,
  ReceivedSpaceInvitationsResponse,
} from "../model/hostTypes";

export interface InvitationsViewProps {
  capabilities: ConsoleCapabilities;
  rootOrigin: string;
  /** Whether the Deployment can send verification emails. */
  emailDelivery?: boolean;
  /** Whether the Deployment configures at least one external sign-in provider. */
  hasExternalProviders?: boolean;
  /** Whether the signed-in Account has an email address on file (defaults to true). */
  hasEmail?: boolean;
  onJoin: (url: string) => void;
  /** Moves to Account & security inside the Console, without a page load. */
  onOpenAccount?: () => void;
  /**
   * Reports how many received invitations still wait, after every change.
   * When `accountId` names the inbox's Account, the report carries that id so
   * the Console can reject a count belonging to an earlier session.
   */
  onPendingCount?: (count: number, accountId?: string) => void;
  /**
   * Registers the inbox reload while this view is mounted, and unregisters it
   * with `null` on unmount so an email verification cannot reload a dismantled
   * view.
   */
  onReload?: (reload: (() => Promise<void>) | null) => void;
  /** The Account that owns this inbox; captured once when the view mounts. */
  accountId?: string | null;
}

type RowAction = { id: string; kind: "accept" | "decline" };

function roleLabel(role: string): string {
  const known = role.toLowerCase();
  if (known === "admin") return t("console.space_invite.role.admin");
  if (known === "member") return t("console.space_invite.role.member");
  return role;
}

export default function InvitationsView(props: InvitationsViewProps) {
  const received = () => props.capabilities.invitations;
  const ownerAccountId = () => props.accountId ?? null;
  let disposed = false;
  let loadGeneration = 0;
  let actionGeneration = 0;
  const [draft, setDraft] = createSignal("");
  const [error, setError] = createSignal<string | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [invitations, setInvitations] = createSignal<ReceivedSpaceInvitation[]>([]);
  const [loadError, setLoadError] = createSignal<string | null>(null);
  const [unverified, setUnverified] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [acting, setActing] = createSignal<RowAction | null>(null);
  const [nameTakenFor, setNameTakenFor] = createSignal<string | null>(null);
  const [nameDraft, setNameDraft] = createSignal("");
  const linkErrorId = createUniqueId();
  const nameHintId = createUniqueId();
  const actionErrorId = createUniqueId();
  let field: HTMLInputElement | undefined;
  let nameField: HTMLInputElement | undefined;

  const domain = () => {
    try {
      return new URL(props.rootOrigin).host;
    } catch {
      return props.rootOrigin;
    }
  };

  function reportPending(next: ReceivedSpaceInvitation[]): void {
    if (disposed) return;
    const owner = ownerAccountId();
    if (owner === null) props.onPendingCount?.(next.length);
    else props.onPendingCount?.(next.length, owner);
  }

  function messageOf(reason: unknown): string {
    return messageFor(reason);
  }

  async function loadReceived(): Promise<void> {
    if (disposed) return;
    const generation = ++loadGeneration;
    setLoading(true);
    setLoadError(null);
    setUnverified(false);
    setNameTakenFor(null);
    setNameDraft("");
    setActionError(null);
    try {
      const answer = await call<ReceivedSpaceInvitationsResponse>(
        "GET",
        hostEndpoints.spaceInvitationsReceived,
      );
      if (disposed || generation !== loadGeneration) return;
      const list = answer?.invitations ?? [];
      setInvitations(list);
      reportPending(list);
    } catch (reason) {
      if (disposed || generation !== loadGeneration) return;
      // An unverified email hides the inbox rather than pretending it is
      // empty: the Account has to verify before any invitation can be read.
      if (reason instanceof HostError && reason.code === "email_unverified") {
        setInvitations([]);
        setUnverified(true);
      } else {
        setLoadError(messageOf(reason));
      }
    } finally {
      if (!disposed && generation === loadGeneration) setLoading(false);
    }
  }

  // The inbox is read once when the section mounts; the pending count the
  // Console nav shows begins from the capability the Control Plane sent. The
  // effect tracks only the capability's availability, not the count beside it,
  // so an accept or decline never re-reads the inbox.
  let inboxRequested = false;
  createEffect(
    () => received().received,
    (available) => {
      if (!available || inboxRequested) return;
      inboxRequested = true;
      void loadReceived();
    },
  );
  props.onReload?.(loadReceived);
  onCleanup(() => {
    disposed = true;
    loadGeneration += 1;
    actionGeneration += 1;
    props.onReload?.(null);
  });

  async function act(
    invitation: ReceivedSpaceInvitation,
    kind: RowAction["kind"],
    displayName?: string,
  ): Promise<void> {
    if (disposed || acting() !== null) return;
    const generation = ++actionGeneration;
    const isCurrent = () => !disposed && generation === actionGeneration;
    setActing({ id: invitation.id, kind });
    setActionError(null);
    let askForName = false;
    try {
      if (kind === "accept") {
        const answer = await call<AcceptedSpaceInvitationResponse>(
          "POST",
          hostEndpoints.spaceInvitationsReceivedByIdAccept(invitation.id),
          displayName === undefined ? undefined : { display_name: displayName },
        );
        if (!isCurrent()) return;
        const next = invitations().filter((entry) => entry.id !== invitation.id);
        setInvitations(next);
        reportPending(next);
        setNameTakenFor(null);
        setNameDraft("");
        // The answer names the way into the Space, so the browser follows it
        // after the list and count already reflect the acceptance.
        if (answer?.url) browserLocation.assign(answer.url);
      } else {
        await call("POST", hostEndpoints.spaceInvitationsReceivedByIdDecline(invitation.id));
        if (!isCurrent()) return;
        const next = invitations().filter((entry) => entry.id !== invitation.id);
        setInvitations(next);
        reportPending(next);
      }
    } catch (reason) {
      if (!isCurrent()) return;
      if (kind === "accept" && reason instanceof HostError && reason.code === "name_taken") {
        // The Space already holds a Member with this display name. The
        // invitation stays pending while the Account chooses another name.
        askForName = true;
        if (displayName !== undefined) setActionError(messageOf(reason));
      } else {
        setNameTakenFor(null);
        setNameDraft("");
        setActionError(messageOf(reason));
      }
    } finally {
      if (isCurrent()) setActing(null);
    }
    if (!isCurrent()) return;
    if (askForName) {
      setNameTakenFor(invitation.id);
      if (displayName === undefined) setNameDraft("");
      queueMicrotask(() => {
        if (isCurrent()) nameField?.focus();
      });
    }
  }

  function submitName(invitation: ReceivedSpaceInvitation, event: SubmitEvent) {
    event.preventDefault();
    if (acting() !== null) return;
    const name = nameDraft().trim();
    if (name === "") {
      setActionError(t("error.displayName"));
      queueMicrotask(() => nameField?.focus());
      return;
    }
    setActionError(null);
    void act(invitation, "accept", name);
  }

  function cancelName() {
    setNameTakenFor(null);
    setNameDraft("");
    setActionError(null);
  }

  const actingOn = (invitation: ReceivedSpaceInvitation, kind: RowAction["kind"]) =>
    acting()?.id === invitation.id && acting()?.kind === kind;

  function submit(event: SubmitEvent) {
    event.preventDefault();
    const link = readInvitationLink(draft(), props.rootOrigin);
    if (link === null) {
      setError(t("console.invitations.link.error", { domain: domain() }));
      queueMicrotask(() => field?.focus());
      return;
    }
    setError(null);
    props.onJoin(link.url);
  }

  const hasEmail = () => props.hasEmail !== false;
  const canVerifyByEmail = () => hasEmail() && props.emailDelivery === true;
  const canVerifyByExternal = () =>
    hasEmail() && !canVerifyByEmail() && props.hasExternalProviders === true;
  const canJoinByLink = () => received().can_join_by_link;
  const unverifiedMessage = () => {
    if (!hasEmail()) {
      return t(
        canJoinByLink()
          ? "console.invitations.received.unverified.noEmail"
          : "console.invitations.received.unverified.noEmailNoLink",
      );
    }
    if (canVerifyByEmail()) return t("console.invitations.received.unverified");
    if (canVerifyByExternal()) return t("console.invitations.received.unverified.external");
    return t(
      canJoinByLink()
        ? "console.invitations.received.unverified.unavailable"
        : "console.invitations.received.unverified.unavailableNoLink",
    );
  };
  const unverifiedActionLabel = () => {
    if (canVerifyByEmail()) return t("console.invitations.received.unverified.action");
    if (canVerifyByExternal()) return t("console.invitations.received.unverified.externalAction");
    return null;
  };

  return (
    <section class="host__section" aria-labelledby="console-invitations-title">
      <div class="host__spaces-head">
        <div class="host__spaces-title">
          <h1 id="console-invitations-title" tabindex="-1">
            {t("console.invitations.title")}
          </h1>
          <span class="host__muted">{t("console.invitations.hint")}</span>
        </div>
      </div>

      <Show when={received().received}>
        <section class="host__section" aria-labelledby="console-received-invitations-title">
          <h2 id="console-received-invitations-title">{t("console.invitations.received.title")}</h2>

          <Show when={unverified()}>
            <Banner
              tone="warning"
              class="host__unverified"
              action={
                <Show when={unverifiedActionLabel()}>
                  {(label) => (
                    <Button
                      variant="quiet"
                      href="/console/account"
                      onClick={(event) => {
                        if (!props.onOpenAccount) return;
                        if (
                          event.button !== 0 ||
                          event.metaKey ||
                          event.ctrlKey ||
                          event.altKey ||
                          event.shiftKey
                        ) {
                          return;
                        }
                        event.preventDefault();
                        props.onOpenAccount();
                      }}
                    >
                      {label()}
                    </Button>
                  )}
                </Show>
              }
            >
              {unverifiedMessage()}
            </Banner>
          </Show>

          <Show when={loadError()}>
            {(message) => (
              <Banner
                tone="error"
                class="host__error"
                action={
                  <Button variant="quiet" onClick={() => void loadReceived()} disabled={loading()}>
                    {t("console.invitations.received.retry")}
                  </Button>
                }
              >
                {message()}
              </Banner>
            )}
          </Show>

          <Show when={loading() && invitations().length === 0 && !loadError() && !unverified()}>
            <LoadingState label={t("console.invitations.received.loading")} />
          </Show>

          <Show when={!loading() && !loadError() && !unverified()}>
            <Show
              when={invitations().length > 0}
              fallback={
                <EmptyState
                  align="start"
                  size="sm"
                  title={t("console.invitations.received.empty")}
                />
              }
            >
              <ul class="host__spaces host__invitation-list">
                <For each={invitations()}>
                  {(invitation) => (
                    <li
                      class={`host__space host__invitation${
                        nameTakenFor() === invitation.id ? " host__invitation--naming" : ""
                      }`}
                    >
                      <div class="host__space-main">
                        <strong>{invitation.space_name}</strong>
                        <span class="host__muted host__invitation-meta">
                          {t("console.invitations.received.meta", {
                            inviter: invitation.inviter,
                            role: roleLabel(invitation.role),
                            time: invitationTime(invitation.expires_at),
                          })}
                        </span>
                      </div>
                      <Show when={nameTakenFor() !== invitation.id}>
                        <div class="host__space-actions">
                          <Button
                            variant="quiet"
                            onClick={() => void act(invitation, "decline")}
                            disabled={acting() !== null}
                          >
                            {t(
                              actingOn(invitation, "decline")
                                ? "console.invitations.received.declining"
                                : "console.invitations.received.decline",
                            )}
                          </Button>
                          <Button
                            variant="primary"
                            onClick={() => void act(invitation, "accept")}
                            disabled={acting() !== null}
                          >
                            {t(
                              actingOn(invitation, "accept")
                                ? "console.invitations.received.accepting"
                                : "console.invitations.received.accept",
                            )}
                          </Button>
                        </div>
                      </Show>
                      <Show when={nameTakenFor() === invitation.id}>
                        <form
                          class="host__invitation-naming"
                          onSubmit={(event) => submitName(invitation, event)}
                        >
                          <strong>{t("console.invitations.nameTaken.title")}</strong>
                          <Field
                            label={t("console.invitations.nameTaken.label")}
                            hint={t("console.invitations.nameTaken.hint")}
                            hintId={nameHintId}
                          >
                            <Input
                              ref={(element) => {
                                nameField = element;
                              }}
                              type="text"
                              autocomplete="nickname"
                              maxlength={64}
                              required
                              ariaInvalid={actionError() !== null}
                              ariaDescribedBy={
                                actionError() === null
                                  ? nameHintId
                                  : `${nameHintId} ${actionErrorId}`
                              }
                              value={nameDraft()}
                              onInput={(event) => {
                                setNameDraft(event.currentTarget.value);
                                setActionError(null);
                              }}
                            />
                          </Field>
                          <div class="host__invitation-naming-actions">
                            <Button
                              variant="quiet"
                              onClick={cancelName}
                              disabled={acting() !== null}
                            >
                              {t("console.invitations.nameTaken.cancel")}
                            </Button>
                            <Button variant="primary" type="submit" disabled={acting() !== null}>
                              {t(
                                actingOn(invitation, "accept")
                                  ? "console.invitations.received.accepting"
                                  : "console.invitations.nameTaken.confirm",
                              )}
                            </Button>
                          </div>
                        </form>
                      </Show>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
            <Show when={actionError()}>
              {(message) => (
                <Banner tone="error" id={actionErrorId} class="host__error">
                  {message()}
                </Banner>
              )}
            </Show>
          </Show>
        </section>
      </Show>

      <Show when={received().can_join_by_link}>
        <section class="host__section" aria-labelledby="console-invitation-link-title">
          <h2 id="console-invitation-link-title">{t("console.invitations.link.title")}</h2>
          <p class="host__muted">{t("console.invitations.link.hint")}</p>
          <form class="host__join-form" onSubmit={submit}>
            <Field label={t("console.invitations.link.label")}>
              <Input
                type="text"
                inputmode="url"
                autocomplete="off"
                spellcheck={false}
                ref={(element) => {
                  field = element;
                }}
                ariaInvalid={error() !== null}
                ariaDescribedBy={error() === null ? undefined : linkErrorId}
                placeholder={t("console.invitations.link.placeholder")}
                value={draft()}
                onInput={(event) => {
                  setDraft(event.currentTarget.value);
                  setError(null);
                }}
              />
            </Field>
            <Button variant="primary" type="submit">
              {t("console.invitations.link.action")}
            </Button>
            <Show when={error()}>
              <Banner tone="error" id={linkErrorId} class="host__error">
                {error()}
              </Banner>
            </Show>
          </form>
        </section>
      </Show>
    </section>
  );
}
