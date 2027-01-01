// A Local Computer's background-process limit inside the Advanced fold. The
// read row stays quiet until the owner edits; offline, pinned, and old-daemon
// states explain themselves without guessing a value.
import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import type { Computer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { canAdjustBackgroundLimit } from "@/shared/lib/computers";
import { invalidArgumentReason, messageFor, type WriteOutcome } from "@/shared/lib/errors";
import { openShortcutLayer } from "@/shared/lib/interaction";
import Button from "@/shared/ui/Button";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";

const MIN_LIMIT = 1;
const MAX_LIMIT = 100;
const DEFAULT_LIMIT = 20;

function parseLimit(draft: string): number | null {
  const trimmed = draft.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const value = Number(trimmed);
  return value >= MIN_LIMIT && value <= MAX_LIMIT ? value : null;
}

export default function ComputerBackgroundLimitSection(props: {
  computer: Computer;
  accountId?: string;
  busy?: boolean;
  onSetBackgroundLimit?: (computer: Computer, limit: number) => Promise<WriteOutcome>;
}) {
  const computer = () => props.computer;
  const [editing, setEditing] = createSignal(false);
  const [draft, setDraft] = createSignal("");
  const [saving, setSaving] = createSignal(false);
  const [saved, setSaved] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let mounted = true;
  let changeButton: HTMLButtonElement | undefined;
  let input: HTMLInputElement | undefined;
  onCleanup(() => {
    mounted = false;
  });

  const current = () => computer().max_background_processes ?? null;
  const pinned = () => computer().max_background_processes_pinned === true;
  const online = () => computer().online === true;
  const editable = () =>
    canAdjustBackgroundLimit(computer(), props.accountId) &&
    props.onSetBackgroundLimit !== undefined;
  const value = () => parseLimit(draft());
  const dirty = () => value() !== null && value() !== current();
  const showWarning = () => {
    const next = value();
    return next !== null && next > 40;
  };
  const sourceLabel = () => {
    if (pinned()) return t("settings.computers.backgroundLimit.pinned");
    return current() === DEFAULT_LIMIT
      ? t("settings.concurrency.source.default")
      : t("settings.concurrency.source.space");
  };

  createEffect(
    () => computer().id,
    () => {
      setEditing(false);
      setDraft("");
      setSaved(false);
      setError(null);
    },
  );
  createEffect(
    () => [editable(), editing()] as const,
    ([canEdit, isEditing]) => {
      if (isEditing && !canEdit) setEditing(false);
    },
  );
  createEffect(
    () => editing(),
    (isEditing) => {
      if (!isEditing) return;
      const layer = {
        id: "computer-background-limit",
        close: () => {
          if (saving()) {
            release = openShortcutLayer(layer);
            return;
          }
          cancelEdit();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );

  function focusChangeButton() {
    queueMicrotask(() => {
      if (changeButton?.isConnected && !changeButton.disabled) changeButton.focus();
    });
  }
  function focusInput() {
    queueMicrotask(() => {
      if (input?.isConnected) input.focus();
    });
  }
  function setInput(element: HTMLInputElement | undefined) {
    input = element;
    if (element) focusInput();
  }
  function beginEdit() {
    if (!editable() || props.busy) return;
    setDraft(String(current() ?? DEFAULT_LIMIT));
    setError(null);
    setSaved(false);
    setEditing(true);
  }
  function cancelEdit(restoreFocus = true) {
    if (saving()) return;
    setEditing(false);
    setError(null);
    if (restoreFocus) focusChangeButton();
  }
  function resetDefault() {
    if (saving() || props.busy) return;
    setDraft(String(DEFAULT_LIMIT));
    setError(null);
  }
  async function save() {
    if (!editing() || saving() || props.busy || !dirty()) return;
    const next = value();
    if (next === null || props.onSetBackgroundLimit === undefined) return;
    setSaving(true);
    setError(null);
    let outcome: WriteOutcome;
    try {
      outcome = await props.onSetBackgroundLimit(computer(), next);
    } catch (reason) {
      outcome = { ok: false, error: reason };
    } finally {
      setSaving(false);
    }
    if (!mounted) return;
    if (!outcome.ok) {
      setError(invalidArgumentReason(outcome.error) ?? messageFor(outcome.error));
      return;
    }
    setEditing(false);
    setSaved(true);
    focusChangeButton();
  }
  function onFormKeyDown(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      cancelEdit();
      return;
    }
    if (event.key === "Enter" && event.target instanceof HTMLInputElement) {
      event.preventDefault();
      void save();
    }
  }

  return (
    <fieldset
      class="computer-advanced__row computer-background-limit"
      aria-label={t("settings.computers.backgroundLimit.title")}
    >
      <Show
        when={editing()}
        fallback={
          <>
            <div class="computer-advanced__line computer-background-limit__read">
              <span class="computer-advanced__label">
                {t("settings.computers.backgroundLimit.title")}
              </span>
              <Show when={current() !== null}>
                <span class="computer-background-limit__value">{current()}</span>
                <span class="computer-background-limit__source">{sourceLabel()}</span>
              </Show>
              <Show when={!pinned() && !online()}>
                <Button
                  ref={(element) => {
                    changeButton = element;
                  }}
                  variant="quiet"
                  size="sm"
                  disabled
                >
                  {t("settings.concurrency.change")}
                </Button>
              </Show>
              <Show when={editable() && !pinned() && online()}>
                <Button
                  ref={(element) => {
                    changeButton = element;
                  }}
                  variant="quiet"
                  size="sm"
                  disabled={props.busy}
                  onClick={beginEdit}
                >
                  {t("settings.concurrency.change")}
                </Button>
              </Show>
            </div>
            <Show when={saved()}>
              <p class="computer-background-limit__saved" role="status">
                <Icon name="check" size="sm" />
                {t("settings.computers.backgroundLimit.saved")}
              </p>
            </Show>
            <Show when={!online()}>
              <p class="computer-background-limit__hint" role="status">
                {t("settings.computers.backgroundLimit.offline")}
              </p>
            </Show>
            <Show when={online() && current() === null}>
              <p class="computer-background-limit__hint" role="status">
                {t("settings.computers.backgroundLimit.updateRequired")}
              </p>
            </Show>
          </>
        }
      >
        <form
          class="computer-background-limit__form"
          aria-label={t("settings.computers.backgroundLimit.title")}
          onSubmit={(event) => {
            event.preventDefault();
            void save();
          }}
          onKeyDown={onFormKeyDown}
        >
          <div class="computer-background-limit__fields">
            <label
              class="computer-advanced__label"
              for={`computer-background-limit-${computer().id}`}
            >
              {t("settings.computers.backgroundLimit.title")}
            </label>
            <Field
              class="computer-background-limit__field"
              error={
                editing() && value() === null
                  ? t("settings.concurrency.invalid", { max: MAX_LIMIT })
                  : undefined
              }
            >
              <Input
                id={`computer-background-limit-${computer().id}`}
                ref={setInput}
                name="max_background_processes"
                type="text"
                inputmode="numeric"
                autocomplete="off"
                ariaLabel={t("settings.computers.backgroundLimit.title")}
                value={draft()}
                disabled={props.busy || saving()}
                onInput={(event) => {
                  setDraft(event.currentTarget.value);
                  setError(null);
                }}
              />
            </Field>
          </div>
          <p class="computer-background-limit__hint">
            {t("settings.computers.backgroundLimit.hint")}
          </p>
          <Show when={showWarning()}>
            <p class="computer-background-limit__warning" role="status">
              <Icon name="info" size="sm" />
              {t("settings.computers.backgroundLimit.warning")}
            </p>
          </Show>
          <Show when={error()}>
            {(message) => (
              <p class="field__error" role="alert">
                {message()}
              </p>
            )}
          </Show>
          <div class="computer-background-limit__actions">
            <Button
              variant="quiet"
              size="sm"
              disabled={props.busy || saving()}
              onClick={resetDefault}
            >
              {t("settings.concurrency.reset")}
            </Button>
            <span class="computer-background-limit__actions-end">
              <Button variant="quiet" size="sm" disabled={saving()} onClick={() => cancelEdit()}>
                {t("common.cancel")}
              </Button>
              <Button
                variant="primary"
                size="sm"
                type="submit"
                disabled={props.busy || saving() || !dirty()}
              >
                {t("common.save")}
              </Button>
            </span>
          </div>
        </form>
      </Show>
    </fieldset>
  );
}
