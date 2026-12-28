import { ApiError as ApiFailure, api } from "@/shared/http";
import "./account.css";
import { createEffect, createSignal, For, onCleanup, onSettled, Show } from "solid-js";
import type { ApiError, PasskeyView } from "@/shared/api";

import { t } from "@/shared/i18n";
import { createPasskey, passkeySupported } from "@/shared/lib/browser";
import { dateTimeLabel } from "@/shared/lib/format";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { LoadingState } from "@/shared/ui/Spinner";
import type { createAccountSectionState, ReadStatus } from "./state";

// The Account section's passkeys. A Space that answers on no public HTTPS
// origin offers none, and the list answers empty; the button then explains
// why instead of asking the browser for a ceremony it cannot run.
export default function AccountPasskeys(props: {
  state: ReturnType<typeof createAccountSectionState>;
  onSessionExpired: () => void;
  // Reports the passkey set after a successful add or removal: true when a
  // passkey is known to exist, false when none remains or the list could not
  // be re-read, and null when the remaining set is unknown. The Account section
  // applies this before its identity re-read so a failed read cannot keep the
  // sign-out controls enabled after the last passkey is gone.
  onChanged?: (hasPasskeys: boolean | null) => void;
}) {
  const { armedPasskeyRemove, setArmedPasskeyRemove } = props.state;
  const [keys, setKeys] = createSignal<Awaited<ReturnType<typeof api.passkeys>> | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [loadStatus, setLoadStatus] = createSignal<ReadStatus>("idle");
  const [status, setStatus] = createSignal<string | null>(null);
  const [newName, setNewName] = createSignal("");
  const [renaming, setRenaming] = createSignal<string | null>(null);
  const [renameDraft, setRenameDraft] = createSignal("");
  const renameTriggers = new Map<string, HTMLButtonElement>();
  let renameInput: HTMLInputElement | undefined;
  let renameForm: HTMLElement | undefined;
  let composing = false;
  let loadRequest = 0;
  onCleanup(() => {
    loadRequest += 1;
  });
  createEffect(
    () => props.state,
    (state) => () => state.setArmedPasskeyRemove(null),
  );

  const supported = () => passkeySupported();

  createEffect(
    () => renaming() !== null && busy(),
    (saving) => {
      if (!saving) return;
      const blockEscape = (event: KeyboardEvent) => {
        if (event.key !== "Escape") return;
        event.preventDefault();
        event.stopImmediatePropagation();
      };
      document.addEventListener("keydown", blockEscape, true);
      return () => document.removeEventListener("keydown", blockEscape, true);
    },
  );

  function sessionExpired(reason: unknown): boolean {
    if (!(reason instanceof ApiFailure) || reason.status !== 401) return false;
    props.onSessionExpired();
    return true;
  }

  async function load() {
    const request = ++loadRequest;
    setLoadStatus("loading");
    try {
      const answer = await api.passkeys();
      if (request !== loadRequest) return;
      setKeys(answer);
      setLoadStatus("ready");
    } catch (reason) {
      if (request !== loadRequest) return;
      if (sessionExpired(reason)) return;
      // A Space that offers no passkey answers not_found, and the list is
      // simply empty; a list that cannot be read says so.
      const missing = reason instanceof ApiFailure && reason.code === "not_found";
      if (missing) {
        setKeys([]);
        setLoadStatus("ready");
      } else {
        // Keep the last successful list; Retry runs this same read again.
        setLoadStatus("error");
      }
    }
  }

  onSettled(() => {
    void load();
  });

  async function add() {
    if (busy()) return;
    if (!validPasskeyName(newName())) {
      setStatus(null);
      setError(t("settings.account.passkeys.name.invalid"));
      return;
    }
    setBusy(true);
    setError(null);
    setStatus(null);
    try {
      const started = await api.passkeyRegisterStart();
      const credential = await createPasskey(started.options);
      if (credential === null) return;
      const name = newName().trim();
      await api.passkeyRegisterFinish(
        started.challenge,
        credential,
        name === "" ? undefined : name,
      );
      setNewName("");
      setStatus(t("settings.account.passkeys.added"));
      // The ceremony created a passkey even if the list refresh fails.
      props.onChanged?.(true);
      await load();
    } catch (reason) {
      if (sessionExpired(reason)) return;
      setError(message(reason));
    } finally {
      setBusy(false);
    }
  }

  function focusRenameInput() {
    queueMicrotask(() => {
      if (renameInput?.isConnected) renameInput.focus();
    });
  }

  function focusRenameTrigger(id: string) {
    queueMicrotask(() => {
      const trigger = renameTriggers.get(id);
      if (trigger?.isConnected && !trigger.disabled) trigger.focus();
    });
  }

  function renameEditorOwnsFocus() {
    return (
      renameForm?.isConnected === true &&
      (document.activeElement === document.body || renameForm.contains(document.activeElement))
    );
  }

  function beginRename(key: PasskeyView) {
    if (busy()) return;
    composing = false;
    setArmedPasskeyRemove(null);
    setRenaming(key.id);
    setRenameDraft(key.name?.trim() ?? "");
    focusRenameInput();
  }

  function cancelRename(restoreFocus = true) {
    const id = renaming();
    composing = false;
    setRenaming(null);
    setRenameDraft("");
    if (restoreFocus && id !== null) focusRenameTrigger(id);
  }

  async function rename(id: string) {
    const name = renameDraft().trim();
    if (renaming() !== id || busy()) return;
    if (!validPasskeyName(name)) {
      setStatus(null);
      setError(t("settings.account.passkeys.name.invalid"));
      focusRenameInput();
      return;
    }
    setBusy(true);
    setError(null);
    setStatus(null);
    try {
      await api.renamePasskey(id, name);
      setKeys((current) =>
        current === null
          ? current
          : current.map((key) =>
              key.id === id ? { ...key, name: name === "" ? null : name } : key,
            ),
      );
      setStatus(t("settings.account.passkeys.rename.done"));
      cancelRename(renameEditorOwnsFocus());
    } catch (reason) {
      if (sessionExpired(reason)) return;
      setError(t("settings.account.passkeys.rename.failed"));
      if (renameEditorOwnsFocus()) focusRenameInput();
    } finally {
      setBusy(false);
    }
  }

  function onRenameEditorKey(event: KeyboardEvent) {
    if (event.key !== "Escape") return;
    if (renameComposing(event)) {
      event.stopPropagation();
      return;
    }
    event.preventDefault();
    event.stopPropagation();
    if (!busy()) cancelRename();
  }

  function renameComposing(event: KeyboardEvent): boolean {
    return composing || event.isComposing || event.keyCode === 229;
  }

  async function remove(id: string) {
    if (busy()) return;
    const removing = keys()?.find((key) => key.id === id);
    setBusy(true);
    setError(null);
    setStatus(null);
    try {
      await api.removePasskey(id);
      if (removing?.currentSession === true) {
        props.onSessionExpired();
        return;
      }
      setArmedPasskeyRemove(null);
      setStatus(t("settings.account.passkeys.removed"));
      // Report the removal before re-reading the list: a slow or failed list
      // read must not leave the old "has a passkey" answer enabling sign-out.
      props.onChanged?.(false);
      await load();
      // If the list did load, refine the answer with the remaining passkeys; an
      // unreadable list stays fail-closed (no confirmed passkey).
      props.onChanged?.(loadStatus() === "ready" ? (keys()?.length ?? 0) > 0 : null);
    } catch (reason) {
      if (sessionExpired(reason)) return;
      setError(message(reason));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div class="panel__form">
      {/* A browser that cannot run the ceremony can neither add a passkey nor
          manage nothing: the list and its row actions stay reachable so a
          passkey added elsewhere is still removable here. */}
      <Show when={supported()}>
        <form
          class="settings-inline-add"
          onSubmit={(event) => {
            event.preventDefault();
            void add();
          }}
        >
          <Field label={t("settings.account.passkeys.nameLabel")}>
            <Input
              name="passkey_name"
              type="text"
              autocomplete="off"
              placeholder={t("settings.account.passkeys.namePlaceholder")}
              disabled={busy()}
              value={newName()}
              onInput={(event) => setNewName(event.currentTarget.value)}
            />
          </Field>
          <Button variant="quiet" icon="plus" type="submit" disabled={busy()}>
            {t("settings.account.passkeys.add")}
          </Button>
        </form>
      </Show>
      <Show when={status()}>
        {(text) => (
          <p class="field__hint" role="status">
            {text()}
          </p>
        )}
      </Show>
      <Show when={loadStatus() === "error"}>
        <Banner
          tone="error"
          action={
            <Button
              variant="quiet"
              disabled={busy() || loadStatus() === "loading"}
              onClick={() => void load()}
            >
              {t("common.retry")}
            </Button>
          }
        >
          {t("settings.account.passkeys.unreadable")}
        </Banner>
      </Show>
      <Show when={error()}>{(text) => <Banner tone="error">{text()}</Banner>}</Show>
      <Show when={loadStatus() === "idle" || loadStatus() === "loading"}>
        <LoadingState label={t("common.loading")} />
      </Show>
      <Show when={keys()}>
        {(list) => (
          <Show
            when={list().length > 0}
            fallback={
              <Show when={loadStatus() === "ready"}>
                <p class="rows__empty">{t("settings.account.passkeys.empty")}</p>
              </Show>
            }
          >
            <div class="rows">
              <For each={list()}>
                {(key) => (
                  <div class="row">
                    <span class="row__text">
                      <span class="row__name">{passkeyName(key)}</span>
                      <span class="row__meta">
                        {t("settings.account.passkeys.addedAt", {
                          time: dateTimeLabel(new Date(key.createdAt / 1000).toISOString()),
                        })}
                      </span>
                      <Show when={sessionCountLabel(key)}>
                        {(label) => <span class="row__meta">{label()}</span>}
                      </Show>
                    </span>
                    <div class="row__actions">
                      <Show when={key.currentSession === true}>
                        <Badge tone="accent">{t("settings.account.passkeys.currentSession")}</Badge>
                      </Show>
                      <Show when={renaming() !== key.id}>
                        <IconButton
                          icon="edit"
                          size="sm"
                          ref={(element) => {
                            renameTriggers.set(key.id, element);
                          }}
                          disabled={busy() || armedPasskeyRemove() !== null}
                          label={t("settings.account.passkeys.rename.aria", {
                            name: passkeyName(key),
                          })}
                          onClick={() => beginRename(key)}
                        />
                        <InlineConfirm
                          armed={armedPasskeyRemove() === key.id}
                          label={t("settings.account.passkeys.remove")}
                          confirmLabel={t("settings.account.passkeys.remove.confirm")}
                          hint={removeHint(key)}
                          actionSize="sm"
                          disabled={busy()}
                          onArm={() => {
                            cancelRename(false);
                            setArmedPasskeyRemove(key.id);
                          }}
                          onCancel={() => setArmedPasskeyRemove(null)}
                          onConfirm={() => remove(key.id)}
                        />
                      </Show>
                    </div>
                    <Show when={renaming() === key.id}>
                      {/* biome-ignore lint/a11y/useSemanticElements: the row editor is a plain group; a fieldset would ship its browser frame because the shared sheet has no fieldset reset. */}
                      <div
                        ref={(element) => {
                          renameForm = element;
                        }}
                        class="row__editor"
                        role="group"
                        aria-label={t("settings.account.passkeys.rename")}
                        onKeyDown={onRenameEditorKey}
                      >
                        <Field label={t("settings.account.passkeys.nameLabel")}>
                          <Input
                            ref={(element) => {
                              renameInput = element;
                              if (element?.isConnected) focusRenameInput();
                            }}
                            name="passkey_rename"
                            type="text"
                            autocomplete="off"
                            placeholder={t("settings.account.passkeys.namePlaceholder")}
                            disabled={busy()}
                            value={renameDraft()}
                            onInput={(event) => setRenameDraft(event.currentTarget.value)}
                            onCompositionStart={() => {
                              composing = true;
                            }}
                            onCompositionEnd={() => {
                              composing = false;
                            }}
                            onKeyDown={(event) => {
                              if (event.key === "Enter" && renameComposing(event)) {
                                event.stopPropagation();
                                return;
                              }
                              if (event.key !== "Enter") return;
                              event.preventDefault();
                              void rename(key.id);
                            }}
                          />
                        </Field>
                        <div class="panel__foot panel__foot--end">
                          <Button variant="quiet" disabled={busy()} onClick={() => cancelRename()}>
                            {t("common.cancel")}
                          </Button>
                          <Button
                            variant="primary"
                            disabled={busy()}
                            onClick={() => void rename(key.id)}
                          >
                            {t("settings.account.passkeys.rename.save")}
                          </Button>
                        </div>
                      </div>
                    </Show>
                  </div>
                )}
              </For>
            </div>
          </Show>
        )}
      </Show>
    </div>
  );
}

const forbiddenPasskeyNameCharacters = /[\p{Cc}\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/u;

function validPasskeyName(name: string): boolean {
  const trimmed = name.trim();
  return (
    trimmed === "" || ([...trimmed].length <= 64 && !forbiddenPasskeyNameCharacters.test(trimmed))
  );
}

function passkeyName(key: PasskeyView): string {
  const name = typeof key.name === "string" ? key.name.trim() : "";
  return name === "" ? t("settings.account.passkeys.one") : name;
}

function sessionCount(key: PasskeyView): number | null {
  const count = key.sessionCount;
  return typeof count === "number" && Number.isFinite(count) && count >= 0 ? count : null;
}

function sessionCountLabel(key: PasskeyView): string | null {
  const count = sessionCount(key);
  if (count === null) return null;
  return t(
    count === 1
      ? "settings.account.passkeys.sessionCount.one"
      : "settings.account.passkeys.sessionCount",
    { count },
  );
}

function removeHint(key: PasskeyView): string {
  const count = sessionCount(key);
  if (count !== null) {
    return t(
      key.currentSession === true
        ? "settings.account.passkeys.remove.currentHint"
        : "settings.account.passkeys.remove.hint",
      { count },
    );
  }
  return t(
    key.currentSession === true
      ? "settings.account.passkeys.remove.currentHint.unknown"
      : "settings.account.passkeys.remove.hint.none",
  );
}

function message(reason: unknown): string {
  if (reason instanceof Error && "code" in reason) {
    const code = (reason as ApiError).code;
    if (code === "conflict") return t("settings.account.passkeys.taken");
    if (code === "not_found") return t("settings.account.passkeys.unavailable");
  }
  if (reason instanceof DOMException && reason.name === "NotAllowedError") {
    return t("settings.account.passkeys.cancelled");
  }

  return t("settings.account.passkeys.failed");
}
