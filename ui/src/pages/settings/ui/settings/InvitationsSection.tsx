import { createEffect, createMemo, createUniqueId, For, Show } from "solid-js";
import { QrCode } from "@/shared/account";
import type { CreatedSpaceInvitation, SpaceInvitation } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { createCopyFeedback } from "@/shared/lib/copyFeedback";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Button from "@/shared/ui/Button";
import { Field, Input, Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { reachesOnlyLocally } from "../../model/reach";
import type { SettingsReadStatus } from "../../model/store";
import type { SettingsSectionHead } from "../SettingsDialog";
import type { SectionProps } from "./SectionProps";
import SettingsAction from "./SettingsAction";
import type { createInvitationsSectionState } from "./sectionState";
import "./MembersSection.css";

// A pending link has no recipient: the note is the reader's own reminder. An
// unnamed link still needs a name, so the list numbers every invitation by
// when it was created. The number is an ordinal in the Space's history, never
// the invitation id, and it stays put as older links expire or are revoked.
function ordinalLabel(ordinal: number | undefined): string {
  return String(ordinal ?? 1).padStart(2, "0");
}

function normalized(value: string): string {
  return value.normalize("NFKC").toLowerCase().replace(/\s+/g, " ").trim();
}

// Names are built from the whole history, not only the pending rows the page
// shows: adding a newer link must not renumber the ones already shared. Two
// notes that differ only by case or by full-width characters collide after
// NFKC, so each colliding row also carries its ordinal.
function invitationNames(invitationList: SpaceInvitation[], unnamed: string): Map<string, string> {
  const ordered = [...invitationList].sort(
    (left, right) => left.created_at - right.created_at || left.id.localeCompare(right.id),
  );
  const ordinals = new Map<string, number>();
  ordered.forEach((invitation, index) => {
    ordinals.set(invitation.id, index + 1);
  });
  const pending = invitationList.filter((invitation) => invitation.status === "pending");
  const bases = new Map<string, string>();
  for (const invitation of pending) {
    const label = invitation.label?.trim() ?? "";
    bases.set(
      invitation.id,
      label === "" ? `${unnamed} ${ordinalLabel(ordinals.get(invitation.id))}` : label,
    );
  }
  const names = new Map<string, string>();
  for (const invitation of pending) {
    let unique = bases.get(invitation.id) ?? "";
    const others = pending.filter((other) => other.id !== invitation.id);
    while (others.some((other) => normalized(bases.get(other.id) ?? "") === normalized(unique))) {
      unique = `${unique} · ${ordinalLabel(ordinals.get(invitation.id))}`;
    }
    names.set(invitation.id, unique);
  }
  return names;
}

export default function InvitationsSection(
  props: SectionProps & {
    state: ReturnType<typeof createInvitationsSectionState>;
    embedded?: boolean;
    onHead?: (head: SettingsSectionHead | null) => void;
    invitations: SpaceInvitation[];
    status: SettingsReadStatus;
    busy: boolean;
    onRefresh: () => Promise<void>;
    onInvite: (label: string, maxUses?: number) => Promise<CreatedSpaceInvitation | null>;
    onRevokeInvitation: (invitation: string) => Promise<boolean>;
  },
) {
  const {
    created,
    setCreated,
    composing,
    setComposing,
    inviteLabel,
    setInviteLabel,
    maxUses,
    setMaxUses,
    armedRevoke,
    setArmedRevoke,
  } = props.state;
  const noteId = createUniqueId();
  const usesId = createUniqueId();
  let inviteCode: HTMLElement | undefined;
  let labelInput: HTMLInputElement | undefined;
  let startButton: HTMLButtonElement | undefined;
  let doneButton: HTMLButtonElement | undefined;
  const copyFeedback = createCopyFeedback({
    resetOnFail: false,
    fallbackElement: () => inviteCode,
    onResult: (outcome) => {
      props.onNote(outcome === "failed" ? "settings.people.copy.failed" : null);
    },
  });

  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown) copyFeedback.reset();
    },
  );

  // The form opens from the header action; the first keystroke belongs to the
  // reader's own note, so focus lands there without an extra click.
  createEffect(
    () => composing(),
    (open) => {
      if (!open) return;
      queueMicrotask(() => labelInput?.focus());
    },
  );

  // Opening the form always starts at one person. The draft survives a phone's
  // Back, but a use limit chosen on an earlier visit never carries over.
  createEffect(
    () => ({ shown: props.shown, composing: composing() }),
    (current) => {
      if (current.shown && current.composing) setMaxUses(1);
    },
  );

  // The one-time link and QR are the finished answer. Its explicit Done clears
  // them; until then nothing on this page replaces them with a new creation.
  createEffect(
    () => created(),
    (answer) => {
      if (answer === null) return;
      queueMicrotask(() => doneButton?.focus());
    },
  );

  // Another Admin may revoke the link while it is on screen, or its last use
  // may land in the list. The secret is gone once the link is no longer
  // pending, so the answer folds back to the list instead of staying as a dead
  // link.
  createEffect(
    () => ({
      answer: created(),
      status: props.status,
      invitations: props.invitations,
      armed: armedRevoke(),
    }),
    (current) => {
      if (current.answer === null || current.status !== "ready") return;
      if (
        current.invitations.some(
          (known) => known.id === current.answer?.invitation.id && known.status === "pending",
        )
      ) {
        return;
      }
      setCreated(null);
      if (current.armed === current.answer.invitation.id) setArmedRevoke(null);
    },
  );

  const pending = () => props.invitations.filter((invitation) => invitation.status === "pending");
  const createdInvitation = () => {
    const answer = created();
    if (answer === null) return null;
    return (
      props.invitations.find((known) => known.id === answer.invitation.id) ?? answer.invitation
    );
  };
  const createdLink = () => {
    const answer = created();
    if (answer === null || typeof answer.url !== "string" || answer.url === "") return null;
    if (
      !props.invitations.some(
        (known) => known.id === answer.invitation.id && known.status === "pending",
      )
    )
      return null;
    return answer.url;
  };
  // The answer's own invitation may land before the list refreshes, so it
  // joins the naming pool until the list includes it.
  const namePool = () => {
    const answer = created();
    if (answer === null) return props.invitations;
    if (props.invitations.some((known) => known.id === answer.invitation.id))
      return props.invitations;
    return [...props.invitations, answer.invitation];
  };
  const names = createMemo(() => invitationNames(namePool(), t("settings.people.invite.unnamed")));
  const nameOf = (invitation: SpaceInvitation) =>
    names().get(invitation.id) ??
    `${t("settings.people.invite.unnamed")} ${ordinalLabel(undefined)}`;
  const expiry = (invitation: SpaceInvitation) => {
    const iso = new Date(Math.floor(invitation.expires_at / 1_000)).toISOString();
    return `${dayLabel(iso, locale())} · ${timeOfDay(iso)}`;
  };
  const usesLabel = (invitation: SpaceInvitation) => {
    const cap = invitation.max_uses ?? 1;
    const used = invitation.use_count ?? 0;
    if (cap === 0) return t("settings.people.invite.usesUnlimited", { used });
    if (cap > 1) return t("settings.people.invite.usesCount", { used, max: cap });
    return t("settings.people.invite.usesOne");
  };
  const meta = (invitation: SpaceInvitation) =>
    `${usesLabel(invitation)} · ${t("settings.people.pending.expires", { time: expiry(invitation) })}`;

  const localReach = () => reachesOnlyLocally(location.hostname);
  const page = () => composing() || created() !== null;
  const heading = () => {
    if (composing()) return t("settings.people.invite.new");
    if (created() !== null) return t("settings.people.invite.created");
    if (pending().length > 0) return t("settings.invitations.active");
    return t("settings.section.invitations");
  };
  const hasContent = () =>
    page() ||
    pending().length > 0 ||
    props.status === "error" ||
    props.status === "idle" ||
    props.status === "loading";

  function startComposing() {
    // Navigation stays available during a refresh. Only submission writes.
    props.onNote(null);
    setArmedRevoke(null);
    setMaxUses(1);
    setComposing(true);
  }

  function finish() {
    if (props.busy) return;
    setComposing(false);
    setMaxUses(1);
    setCreated(null);
    setArmedRevoke(null);
    copyFeedback.reset();
    props.onNote(null);
    queueMicrotask(() => startButton?.focus());
  }

  createEffect(
    () =>
      props.shown && page()
        ? {
            title: heading(),
            backLabel: t("settings.people.invite.back"),
            onBack: finish,
          }
        : null,
    (head) => {
      props.onHead?.(head);
    },
  );
  createEffect(
    () => props.shown && !!props.onHead && page(),
    (open) => {
      if (!open) return;
      // Escape pops the layer before dispatch. During creation the result
      // still belongs to this page, so keep the next Escape here as well.
      const layer = {
        id: "invitation",
        close: () => {
          if (props.busy) release = openShortcutLayer(layer);
          else finish();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );

  async function invite() {
    if (props.busy) return;
    copyFeedback.reset();
    props.onNote(null);
    const answer = await props.onInvite(inviteLabel().trim(), maxUses());
    if (answer === null) return;
    setInviteLabel("");
    setMaxUses(1);
    if (typeof answer.url !== "string" || answer.url === "") {
      props.onNote("settings.people.invite.again");
      return;
    }
    // The form closes as the one-time answer appears: one create, one answer.
    // Another create needs an explicit Done first.
    setComposing(false);
    setCreated(answer);
  }

  async function copy() {
    const link = createdLink();
    if (link === null) return;
    await copyFeedback.copy(link);
  }

  async function revoke(invitation: string) {
    if (props.busy) return;
    props.onNote(null);
    if (await props.onRevokeInvitation(invitation)) {
      setArmedRevoke(null);
      if (created()?.invitation.id === invitation) {
        setCreated(null);
        copyFeedback.reset();
      }
      props.onNote("settings.people.revoke.done");
    }
  }

  return (
    <Show when={props.shown}>
      <SettingsAction>
        <Show
          when={created() !== null}
          fallback={
            <Show
              when={composing()}
              fallback={
                <Button
                  ref={(element) => {
                    startButton = element;
                  }}
                  variant="primary"
                  onClick={startComposing}
                  ariaLabel={t("settings.people.invite.action")}
                >
                  <Icon name="plus" size="sm" />
                  <span class="settings-invites__action-label">
                    {t("settings.people.invite.action")}
                  </span>
                </Button>
              }
            >
              <Show when={!props.onHead}>
                <Button onClick={finish}>{t("settings.people.invite.cancel")}</Button>
              </Show>
            </Show>
          }
        >
          <Button
            ref={(element) => {
              doneButton = element;
            }}
            variant="primary"
            onClick={finish}
            ariaLabel={t("settings.people.invite.done")}
          >
            <Icon name="check" size="sm" />
            <span class="settings-invites__action-label">{t("settings.people.invite.done")}</span>
          </Button>
        </Show>
      </SettingsAction>

      <Show when={hasContent()}>
        <section
          class={[
            props.embedded ? "settings-section__block" : "settings-section",
            "settings-invites",
            page() ? "settings-invites--page" : "",
          ]
            .filter(Boolean)
            .join(" ")}
          aria-label={t("settings.section.invitations")}
        >
          <Show
            when={props.embedded}
            fallback={<h2 class="settings-section__title">{heading()}</h2>}
          >
            <Show when={!page() || !props.onHead}>
              <h3 class="panel__subtitle settings-invites__heading">{heading()}</h3>
            </Show>
          </Show>

          <Show when={props.status === "error"}>
            <div class="settings-error-bar">
              <p class="panel__note">{t("settings.read.error")}</p>
              <Button
                variant="quiet"
                disabled={props.status === "loading"}
                onClick={() => void props.onRefresh()}
              >
                {t("common.retry")}
              </Button>
            </div>
          </Show>
          <Show when={props.status === "idle" || props.status === "loading"}>
            <p class="rows__empty" role="status">
              {t("common.loading")}
            </p>
          </Show>

          <Show when={composing()}>
            <form
              class="settings-invite-form"
              onSubmit={(event) => {
                event.preventDefault();
                void invite();
              }}
            >
              <Field label={t("settings.people.invite.note")} forId={noteId}>
                <Input
                  id={noteId}
                  ref={(element) => {
                    labelInput = element;
                  }}
                  value={inviteLabel()}
                  placeholder={t("settings.people.invite.placeholder")}
                  autocomplete="off"
                  onInput={(event) => setInviteLabel(event.currentTarget.value)}
                />
              </Field>
              <Field label={t("settings.people.invite.maxUses")} forId={usesId}>
                <Select
                  id={usesId}
                  value={String(maxUses())}
                  disabled={props.busy}
                  onChange={(event) => setMaxUses(Number(event.currentTarget.value))}
                >
                  <option value="1">{t("settings.people.invite.maxUses.one")}</option>
                  <option value="10">{t("settings.people.invite.maxUses.ten")}</option>
                  <option value="50">{t("settings.people.invite.maxUses.fifty")}</option>
                  <option value="0">{t("settings.people.invite.maxUses.unlimited")}</option>
                </Select>
              </Field>
              <Button type="submit" variant="primary" disabled={props.busy}>
                <Icon name="plus" size="sm" />
                {props.busy ? t("common.working") : t("settings.people.invite")}
              </Button>
            </form>
          </Show>

          <Show when={createdLink()}>
            {(link) => (
              <Show when={createdInvitation()}>
                {(known) => (
                  <section class="invite" aria-label={t("settings.people.invite.created")}>
                    <div class="invite__details">
                      <div class="settings-invites__result-head">
                        <span class="settings-invites__result-icon">
                          <Icon name="link" size="lg" />
                        </span>
                        <span class="row__text">
                          <span class="row__name">{nameOf(known())}</span>
                          <span class="row__meta">{meta(known())}</span>
                        </span>
                      </div>
                      <div class="field">
                        <span class="field__label">{t("settings.people.invite.link")}</span>
                        <code
                          ref={(element) => {
                            inviteCode = element;
                          }}
                          class="invite__link mono"
                          tabindex="0"
                        >
                          {link()}
                        </code>
                      </div>
                      <p class="panel__note">{t("settings.people.invite.once")}</p>
                      <div class="invite__actions">
                        <Button
                          variant="quiet"
                          disabled={copyFeedback.state() === "working"}
                          onClick={() => void copy()}
                        >
                          <Icon
                            name={copyFeedback.state() === "copied" ? "check" : "copy"}
                            size="sm"
                          />
                          {copyFeedback.state() === "copied"
                            ? t("settings.people.copied")
                            : t("settings.people.copy")}
                        </Button>
                        <InlineConfirm
                          armed={armedRevoke() === known().id}
                          label={t("settings.people.invite.revoke")}
                          actionClass="btn btn--ghost"
                          ariaLabel={t("settings.people.revoke.named", {
                            name: nameOf(known()),
                          })}
                          confirmLabel={t("settings.people.revoke.armed")}
                          hint={t("settings.people.revoke.named.hint", {
                            name: nameOf(known()),
                          })}
                          disabled={props.busy}
                          onArm={() => setArmedRevoke(known().id)}
                          onCancel={() => setArmedRevoke(null)}
                          onConfirm={() => revoke(known().id)}
                        />
                        <span class="sr-only" role="status" aria-live="polite">
                          {copyFeedback.state() === "copied" ? t("settings.people.copied") : ""}
                        </span>
                      </div>
                    </div>
                    <QrCode value={link()} label={t("settings.people.qr")} />
                  </section>
                )}
              </Show>
            )}
          </Show>

          <Show when={!composing() && created() === null && pending().length > 0}>
            <div class="rows">
              <For each={pending()}>
                {(invitation) => (
                  <div class="row settings-invite">
                    <span class="settings-invites__row-icon">
                      <Icon name="link" size="sm" />
                    </span>
                    <span class="row__text">
                      <span class="row__name">{nameOf(invitation)}</span>
                      <span class="row__meta">{meta(invitation)}</span>
                    </span>
                    <InlineConfirm
                      armed={armedRevoke() === invitation.id}
                      label={t("settings.people.revoke")}
                      actionClass="btn btn--ghost"
                      ariaLabel={t("settings.people.revoke.named", {
                        name: nameOf(invitation),
                      })}
                      confirmLabel={t("settings.people.revoke.armed")}
                      hint={t("settings.people.revoke.named.hint", {
                        name: nameOf(invitation),
                      })}
                      disabled={props.busy}
                      onArm={() => setArmedRevoke(invitation.id)}
                      onCancel={() => setArmedRevoke(null)}
                      onConfirm={() => revoke(invitation.id)}
                    />
                  </div>
                )}
              </For>
            </div>
          </Show>

          <Show when={localReach() && (composing() || created() !== null)}>
            <p class="panel__note">{t("settings.people.invite.local")}</p>
          </Show>
        </section>
      </Show>
    </Show>
  );
}
