import { createEffect, createSignal, createUniqueId, onCleanup, Show } from "solid-js";
import type { SpaceLimitEntry, SpaceLimitSource, SpaceLimitsView } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DetailRow from "@/shared/ui/DetailRow";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input } from "@/shared/ui/Field";
import type { SpaceLimitsPatch, SpaceLimitsSaveResult } from "../../model/store";
import "./ConcurrencyLimitsFold.css";

const HARD_MAX_RUNS_PER_BOT = 64;
const HARD_MAX_SUBAGENTS = 64;
const HARD_MAX_AUTOMATIONS = 100;

function parseDraft(draft: string, ceiling: number): number | null {
  const trimmed = draft.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const value = Number(trimmed);
  return value >= 1 && value <= ceiling ? value : null;
}

export interface ConcurrencyLimitsFoldProps {
  limits: SpaceLimitsView;
  open: boolean;
  onToggle: (open: boolean) => void;
  canEdit: boolean;
  busy?: boolean;
  onNote: (key: MessageKey | null) => void;
  onSetSpaceLimits?: (patch: SpaceLimitsPatch) => Promise<SpaceLimitsSaveResult>;
}

// The Space's three hot-reloadable concurrency limits plus, for administrators,
// live occupancy. The read-only list keeps the everyday surface quiet; edits
// open inline and send only the fields that changed so two admins never
// overwrite each other.
export default function ConcurrencyLimitsFold(props: ConcurrencyLimitsFoldProps) {
  const idBase = createUniqueId();
  const runsId = `${idBase}-runs`;
  const subagentsId = `${idBase}-subagents`;
  const automationsId = `${idBase}-automations`;

  const [editing, setEditing] = createSignal(false);
  const [runsDraft, setRunsDraft] = createSignal("");
  const [subagentsDraft, setSubagentsDraft] = createSignal("");
  const [automationsDraft, setAutomationsDraft] = createSignal("");
  const [runsTouched, setRunsTouched] = createSignal(false);
  const [subagentsTouched, setSubagentsTouched] = createSignal(false);
  const [automationsTouched, setAutomationsTouched] = createSignal(false);
  const [saving, setSaving] = createSignal(false);

  let mounted = true;
  let changeButton: HTMLButtonElement | undefined;
  let runsInput: HTMLInputElement | undefined;
  onCleanup(() => {
    mounted = false;
  });

  const limits = () => props.limits;
  const runsEntry = () => limits().max_concurrent_runs_per_bot;
  const subagentsEntry = () => limits().max_concurrent_subagents;
  const automationsEntry = () => limits().automations_concurrent;
  const canEdit = () => props.canEdit && props.onSetSpaceLimits !== undefined;

  const runsValue = () => parseDraft(runsDraft(), runsEntry().ceiling);
  const subagentsValue = () => parseDraft(subagentsDraft(), subagentsEntry().ceiling);
  const automationsValue = () => parseDraft(automationsDraft(), automationsEntry().ceiling);

  const runsError = () =>
    editing() && runsValue() === null
      ? t("settings.concurrency.invalid", { max: runsEntry().ceiling })
      : undefined;
  const subagentsError = () =>
    editing() && subagentsValue() === null
      ? t("settings.concurrency.invalid", { max: subagentsEntry().ceiling })
      : undefined;
  const automationsError = () =>
    editing() && automationsValue() === null
      ? t("settings.concurrency.invalid", { max: automationsEntry().ceiling })
      : undefined;

  const softWarning = () => {
    const runs = runsValue();
    const subagents = subagentsValue();
    const automations = automationsValue();
    return (
      (runs !== null && runs > 8) ||
      (subagents !== null && subagents > 8) ||
      (runs !== null && subagents !== null && runs + subagents > 16) ||
      (automations !== null && automations > 10)
    );
  };

  const automationsOverRuns = () => {
    const runs = runsValue();
    const automations = automationsValue();
    return runs !== null && automations !== null && automations > runs;
  };

  const runsHint = () =>
    t("settings.concurrency.runs.hint", {
      max: runsEntry().ceiling,
      default: runsEntry().default,
    });
  const subagentsHint = () =>
    t("settings.concurrency.subagents.hint", {
      max: subagentsEntry().ceiling,
      default: subagentsEntry().default,
    });
  const automationsHint = () => {
    const hint = t("settings.concurrency.automations.hint", {
      max: automationsEntry().ceiling,
      default: automationsEntry().default,
    });
    return automationsOverRuns()
      ? `${hint} ${t("settings.concurrency.automations.relation")}`
      : hint;
  };

  function changedFields(): SpaceLimitsPatch {
    const patch: SpaceLimitsPatch = {};
    const runs = runsValue();
    if (runs !== null && runs !== runsEntry().value) {
      patch.max_concurrent_runs_per_bot = runs;
    }
    const subagents = subagentsValue();
    if (subagents !== null && subagents !== subagentsEntry().value) {
      patch.max_concurrent_subagents = subagents;
    }
    const automations = automationsValue();
    if (automations !== null && automations !== automationsEntry().value) {
      patch.automations_concurrent = automations;
    }
    return patch;
  }

  function patchHasFields(patch: SpaceLimitsPatch): boolean {
    return (
      patch.max_concurrent_runs_per_bot !== undefined ||
      patch.max_concurrent_subagents !== undefined ||
      patch.automations_concurrent !== undefined
    );
  }

  function resetFields(): SpaceLimitsPatch {
    const patch: SpaceLimitsPatch = {};
    if (runsEntry().source === "space") patch.max_concurrent_runs_per_bot = null;
    if (subagentsEntry().source === "space") patch.max_concurrent_subagents = null;
    if (automationsEntry().source === "space") patch.automations_concurrent = null;
    return patch;
  }

  const dirty = () => patchHasFields(changedFields());
  const canSave = () =>
    !props.busy &&
    !saving() &&
    runsValue() !== null &&
    subagentsValue() !== null &&
    automationsValue() !== null &&
    dirty();
  const hasResetFields = () => patchHasFields(resetFields());

  // A concurrent update from another admin refreshes the untouched fields
  // while a field the reader already changed keeps its draft.
  createEffect(
    () => (editing() && !runsTouched() ? runsEntry().value : null),
    (value) => {
      if (value !== null) setRunsDraft(String(value));
    },
  );
  createEffect(
    () => (editing() && !subagentsTouched() ? subagentsEntry().value : null),
    (value) => {
      if (value !== null) setSubagentsDraft(String(value));
    },
  );
  createEffect(
    () => (editing() && !automationsTouched() ? automationsEntry().value : null),
    (value) => {
      if (value !== null) setAutomationsDraft(String(value));
    },
  );

  createEffect(
    () => [props.open, canEdit(), editing()] as const,
    ([open, canEditNow, isEditing]) => {
      if (!isEditing || (open && canEditNow)) return;
      setEditing(false);
    },
  );

  createEffect(
    () => editing(),
    (isEditing) => {
      if (!isEditing) return;
      // Escape unwinds one surface at a time: while this editor is open the
      // app's top shortcut layer cancels only the editor, never the whole
      // Settings dialog. While saving, keep the layer armed so Escape is
      // swallowed instead of closing the dialog.
      const layer = {
        id: "concurrency-limits",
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

  function focusFirstInput() {
    queueMicrotask(() => {
      if (runsInput?.isConnected) runsInput.focus();
    });
  }

  function setRunsInput(element: HTMLInputElement | undefined) {
    runsInput = element;
    if (element) focusFirstInput();
  }

  function beginEdit() {
    if (!canEdit() || props.busy) return;
    setRunsTouched(false);
    setSubagentsTouched(false);
    setAutomationsTouched(false);
    setRunsDraft(String(runsEntry().value));
    setSubagentsDraft(String(subagentsEntry().value));
    setAutomationsDraft(String(automationsEntry().value));
    setEditing(true);
  }

  function cancelEdit(restoreFocus = true) {
    if (saving()) return;
    setEditing(false);
    if (restoreFocus) focusChangeButton();
  }

  function sourceLabel(source: SpaceLimitSource): string {
    switch (source) {
      case "config":
        return t("settings.concurrency.source.config");
      case "space":
        return t("settings.concurrency.source.space");
      default:
        return t("settings.concurrency.source.default");
    }
  }

  function limitNote(entry: SpaceLimitEntry, hardMax: number): string {
    const parts = [sourceLabel(entry.source)];
    if (entry.ceiling < hardMax) {
      parts.push(t("settings.concurrency.ceiling", { ceiling: entry.ceiling }));
    }
    if (entry.clamped) {
      parts.push(t("settings.concurrency.clamped", { effective: entry.value }));
    }
    return parts.join(" · ");
  }

  const usage = () => (props.canEdit ? limits().usage : undefined);
  const runsUsage = () => {
    const live = usage();
    if (live === undefined) return null;
    return live.queued_main > 0
      ? t("settings.concurrency.usage.runsQueued", {
          running: live.running_main,
          queued: live.queued_main,
        })
      : t("settings.concurrency.usage.runs", { running: live.running_main });
  };
  const subagentsUsage = () => {
    const live = usage();
    if (live === undefined) return null;
    return live.queued_subagents > 0
      ? t("settings.concurrency.usage.subagentsQueued", {
          running: live.running_subagents,
          queued: live.queued_subagents,
        })
      : t("settings.concurrency.usage.subagents", { running: live.running_subagents });
  };
  const automationsUsage = () => {
    const live = usage();
    if (live === undefined) return null;
    return t("settings.concurrency.usage.automations", { count: live.active_automations });
  };

  async function writeLimits(patch: SpaceLimitsPatch, restoreFocusOnFailure: boolean) {
    props.onNote(null);
    setSaving(true);
    let result: SpaceLimitsSaveResult = { ok: false, activeAboveLimit: false };
    try {
      if (props.onSetSpaceLimits) result = await props.onSetSpaceLimits(patch);
    } catch {
      result = { ok: false, activeAboveLimit: false };
    } finally {
      setSaving(false);
    }
    if (!mounted) return;
    if (result.ok) {
      if (result.activeAboveLimit) props.onNote("settings.concurrency.savedActiveAboveLimit");
      setEditing(false);
      focusChangeButton();
    } else {
      if (restoreFocusOnFailure) focusFirstInput();
    }
  }

  function save() {
    if (!editing() || saving() || props.busy || !canSave()) return;
    void writeLimits(changedFields(), true);
  }

  function reset() {
    if (!editing() || saving() || props.busy || !hasResetFields()) return;
    void writeLimits(resetFields(), false);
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
      save();
    }
  }

  function onFormSubmit(event: SubmitEvent) {
    event.preventDefault();
    save();
  }

  const summary = () => {
    const current = limits();
    return t("settings.concurrency.summary", {
      runs: current.max_concurrent_runs_per_bot.value,
      subagents: current.max_concurrent_subagents.value,
      automations: current.automations_concurrent.value,
    });
  };

  return (
    <Disclosure
      class="settings-fold settings-concurrency-fold"
      data-preferences-anchor="concurrency"
      summaryClass="settings-fold__summary"
      open={props.open}
      onToggle={props.onToggle}
      summary={
        <>
          <span class="settings-fold__text">
            <span class="settings-fold__label">{t("settings.concurrency.title")}</span>
          </span>
          <span class="settings-fold__value settings-concurrency-fold__value">{summary()}</span>
        </>
      }
    >
      <Show when={props.open}>
        <div class="settings-concurrency__intro">
          <p class="panel__note">{t("settings.concurrency.note")}</p>
          <Show when={!editing() && canEdit()}>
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

        <Show
          when={editing()}
          fallback={
            <>
              <div class="detail-list settings-concurrency__rows">
                <DetailRow
                  label={t("settings.concurrency.runs.label")}
                  note={limitNote(runsEntry(), HARD_MAX_RUNS_PER_BOT)}
                  class="detail-row--inline"
                >
                  <span class="settings-concurrency__value">
                    <span class="settings-concurrency__number">{runsEntry().value}</span>
                    <Show when={runsUsage()}>
                      {(text) => <span class="settings-concurrency__usage">{text()}</span>}
                    </Show>
                  </span>
                </DetailRow>
                <DetailRow
                  label={t("settings.concurrency.subagents.label")}
                  note={limitNote(subagentsEntry(), HARD_MAX_SUBAGENTS)}
                  class="detail-row--inline"
                >
                  <span class="settings-concurrency__value">
                    <span class="settings-concurrency__number">{subagentsEntry().value}</span>
                    <Show when={subagentsUsage()}>
                      {(text) => <span class="settings-concurrency__usage">{text()}</span>}
                    </Show>
                  </span>
                </DetailRow>
                <DetailRow
                  label={t("settings.concurrency.automations.label")}
                  note={limitNote(automationsEntry(), HARD_MAX_AUTOMATIONS)}
                  class="detail-row--inline"
                >
                  <span class="settings-concurrency__value">
                    <span class="settings-concurrency__number">{automationsEntry().value}</span>
                    <Show when={automationsUsage()}>
                      {(text) => <span class="settings-concurrency__usage">{text()}</span>}
                    </Show>
                  </span>
                </DetailRow>
              </div>
              <Show when={!canEdit()}>
                <p class="panel__note">{t("settings.general.readOnly")}</p>
              </Show>
            </>
          }
        >
          <form
            class="settings-concurrency__form"
            aria-label={t("settings.concurrency.title")}
            onSubmit={onFormSubmit}
            onKeyDown={onFormKeyDown}
          >
            <div class="settings-concurrency__fields">
              <Field
                label={t("settings.concurrency.runs.label")}
                forId={runsId}
                hint={runsHint()}
                error={runsError()}
              >
                <Input
                  id={runsId}
                  ref={setRunsInput}
                  type="number"
                  min={1}
                  max={runsEntry().ceiling}
                  step="1"
                  inputmode="numeric"
                  name="max_concurrent_runs_per_bot"
                  value={runsDraft()}
                  ariaInvalid={runsValue() === null}
                  onInput={(event) => {
                    setRunsTouched(true);
                    setRunsDraft(event.currentTarget.value);
                  }}
                />
              </Field>
              <Field
                label={t("settings.concurrency.subagents.label")}
                forId={subagentsId}
                hint={subagentsHint()}
                error={subagentsError()}
              >
                <Input
                  id={subagentsId}
                  type="number"
                  min={1}
                  max={subagentsEntry().ceiling}
                  step="1"
                  inputmode="numeric"
                  name="max_concurrent_subagents"
                  value={subagentsDraft()}
                  ariaInvalid={subagentsValue() === null}
                  onInput={(event) => {
                    setSubagentsTouched(true);
                    setSubagentsDraft(event.currentTarget.value);
                  }}
                />
              </Field>
              <Field
                label={t("settings.concurrency.automations.label")}
                forId={automationsId}
                hint={automationsHint()}
                error={automationsError()}
              >
                <Input
                  id={automationsId}
                  type="number"
                  min={1}
                  max={automationsEntry().ceiling}
                  step="1"
                  inputmode="numeric"
                  name="automations_concurrent"
                  value={automationsDraft()}
                  ariaInvalid={automationsValue() === null}
                  onInput={(event) => {
                    setAutomationsTouched(true);
                    setAutomationsDraft(event.currentTarget.value);
                  }}
                />
              </Field>
            </div>
            <Show when={softWarning()}>
              <Banner tone="warning">{t("settings.concurrency.warning")}</Banner>
            </Show>
            <div class="settings-concurrency__foot">
              <Button
                variant="quiet"
                type="button"
                disabled={props.busy || saving() || !hasResetFields()}
                onClick={reset}
              >
                {t("settings.concurrency.reset")}
              </Button>
              <div class="settings-concurrency__actions">
                <Button
                  variant="quiet"
                  type="button"
                  disabled={saving()}
                  onClick={() => cancelEdit()}
                >
                  {t("common.cancel")}
                </Button>
                <Button variant="primary" type="submit" disabled={!canSave()} loading={saving()}>
                  {t("common.save")}
                </Button>
              </div>
            </div>
          </form>
        </Show>
      </Show>
    </Disclosure>
  );
}
