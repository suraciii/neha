import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import type {
  Account,
  ApprovalExceptionView,
  ApprovalMode,
  Bot,
  Computer,
  EffectiveReviewModel,
  LocalExecutionPolicy,
  Model,
  Provider,
  ReviewModelSource,
  Rule,
  User,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { computerDisplayName, isCurrentComputer } from "@/shared/lib/computers";
import { modelUsable } from "@/shared/lib/models";
import { groupRulesForDisplay } from "@/shared/lib/tools";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import ConfirmDialog from "@/shared/ui/ConfirmDialog";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Radio from "@/shared/ui/Radio";
import type { SettingsReadStatus } from "../../model/store";
import { recordedExecutionPolicy } from "./computers/presentation";
import PermissionChoice from "./PermissionChoice";
import { createToolsFormState, type ToolsFormState } from "./sectionState";
import ToolsPermissions, { type ToolsDraftState } from "./ToolsPermissions";
import "./SettingsGroup.css";
import "./ApprovalsSection.css";

const PAYMENTS_ID = "builtin:payments";
const TEXT_LIMIT = 200;
const EXCEPTION_LIMIT = 20;

const MODE_ORDER: ApprovalMode[] = ["standard", "auto", "never_ask"];

const MODE_COPY: Record<ApprovalMode, { label: MessageKey; hint: MessageKey }> = {
  standard: {
    label: "settings.approvals.standard",
    hint: "settings.approvals.standard.hint",
  },
  auto: {
    label: "settings.approvals.auto",
    hint: "settings.approvals.auto.hint",
  },
  never_ask: {
    label: "settings.approvals.neverAsk",
    hint: "settings.approvals.neverAsk.hint",
  },
};

const RELATION_COPY: Record<ApprovalMode, MessageKey> = {
  standard: "settings.approvals.computers.relation.standard",
  auto: "settings.approvals.computers.relation.auto",
  never_ask: "settings.approvals.computers.relation.neverAsk",
};

const SOURCE_LABEL: Record<ReviewModelSource, MessageKey> = {
  space: "settings.approvals.source.space",
  config: "settings.approvals.source.config",
  default: "settings.approvals.source.default",
  personal: "settings.approvals.source.personal",
};

type PaymentMode = "ask" | "follow";
type ExceptionEffect = "ask" | "allow";
type ConfirmLayer = { kind: "payment" } | { kind: "model"; value: string; name: string } | null;

export interface ApprovalsSectionProps {
  shown: boolean;
  account: Account;
  busy: boolean;
  approvalMode: ApprovalMode;
  autoReviewAvailable: boolean | null;
  reviewModelConfigured: string | null;
  reviewModelEffective: EffectiveReviewModel | null;
  approvalExceptions: ApprovalExceptionView[];
  models: Model[];
  providers: Provider[];
  computers: Computer[];
  bots: Bot[];
  users: User[];
  rules: Rule[];
  rulesStatus: SettingsReadStatus;
  soloLocal: boolean;
  onApprovalMode: (mode: ApprovalMode) => Promise<boolean>;
  onReviewModel: (model: string | null) => Promise<boolean>;
  onAddException: (effect: ExceptionEffect, text: string) => Promise<boolean>;
  onRemoveException: (id: string) => Promise<boolean>;
  onToggleException: (id: string, enabled: boolean) => Promise<boolean>;
  /** Opens the owning Computer's real detail page in Settings → Computers. */
  onOpenComputer: (computer: string) => void;
  /** Opens the Computers directory, preserving this subpage and its draft. */
  onOpenComputers?: () => void;
  onSetExecutionPolicy: (computer: Computer, policy: LocalExecutionPolicy) => Promise<boolean>;
  onRefreshRules: () => Promise<void>;
  onRemoveRules: (rules: string[]) => Promise<boolean>;
  onAddRule: (rule: {
    bot: string;
    effect: Rule["effect"];
    tool: string;
    command_prefix: string | null;
    path_prefix: string | null;
    computer?: string | null;
  }) => Promise<boolean>;
  /** The shell owns navigation to and from the tool subpage. */
  toolsOpen: boolean;
  onOpenTools: () => void;
  /** The dialog-lifetime draft of the add-rule form. */
  toolsForm?: ToolsFormState;
  /** The shell asks before discarding drafts; this reports what is at risk. */
  onDraftChange?: (state: ToolsDraftState) => void;
  /** A menu, confirmation, or armed removal is a temporary layer for phone Back. */
  onLayerChange?: (open: boolean) => void;
  /** Incrementing token: the User chose Discard, so drop every draft. */
  discardToken?: number;
}

// The permissions pane: three approval modes, the payment confirmation, the
// effective approval model, plain-language exceptions, the tool-rule subpage,
// and the owner's Local/SSH computers. Every write is optimistic only until
// the Space answers; a refusal restores the confirmed value and says so.
export default function ApprovalsSection(props: ApprovalsSectionProps) {
  const localToolsForm = createToolsFormState();
  const toolsForm = createMemo(() => props.toolsForm ?? localToolsForm);
  const [approvalError, setApprovalError] = createSignal<MessageKey | null>(null);
  const [modeDraft, setModeDraft] = createSignal<ApprovalMode | null>(null);
  const [paymentError, setPaymentError] = createSignal<MessageKey | null>(null);
  const [togglingPayment, setTogglingPayment] = createSignal(false);
  const [modelSaving, setModelSaving] = createSignal(false);
  const [modelError, setModelError] = createSignal<MessageKey | null>(null);
  const [modal, setModal] = createSignal<ConfirmLayer>(null);
  const [openChoice, setOpenChoice] = createSignal<string | null>(null);
  // One draft per list, not one for the pane: switching to the other editor,
  // or out of Auto review, keeps what was already typed.
  const [exceptionDrafts, setExceptionDrafts] = createSignal<Record<ExceptionEffect, string>>({
    ask: "",
    allow: "",
  });
  const [editingException, setEditingException] = createSignal<ExceptionEffect | null>(null);
  const [exceptionSaving, setExceptionSaving] = createSignal(false);
  const [exceptionError, setExceptionError] = createSignal<{
    effect: ExceptionEffect;
    key: MessageKey;
  } | null>(null);
  const [armedException, setArmedException] = createSignal<string | null>(null);
  const [removingException, setRemovingException] = createSignal<string | null>(null);
  const [policyDraft, setPolicyDraft] = createSignal<{
    computer: string;
    policy: LocalExecutionPolicy;
  } | null>(null);
  const [policyError, setPolicyError] = createSignal<MessageKey | null>(null);
  const [toolsState, setToolsState] = createSignal<ToolsDraftState>({
    dirty: false,
    saving: false,
  });
  const [toolsLayer, setToolsLayer] = createSignal(false);

  let manageButton: HTMLButtonElement | undefined;
  let exceptionInput: HTMLTextAreaElement | undefined;

  const modelLayer = createMemo(() => {
    const layer = modal();
    return layer !== null && layer.kind === "model" ? layer : null;
  });

  const activeMode = () => modeDraft() ?? props.approvalMode;
  const isAuto = () => activeMode() === "auto";

  async function chooseMode(mode: ApprovalMode) {
    if (modeDraft() !== null || props.busy) return;
    if (mode === props.approvalMode) return;
    setApprovalError(null);
    setModeDraft(mode);
    let saved = false;
    try {
      saved = await props.onApprovalMode(mode);
    } catch {
      saved = false;
    } finally {
      setModeDraft(null);
    }
    if (!saved) setApprovalError("settings.approvals.error");
  }

  // The built-in payment exception is on by default. Turning it off is the
  // User's "follow the approval rules" choice: it never promises that a payment
  // goes through, only that no separate payment card always asks.
  const paymentsException = () =>
    props.approvalExceptions.find((exception) => exception.id === PAYMENTS_ID);
  const paymentMode = (): PaymentMode =>
    (paymentsException()?.enabled ?? true) ? "ask" : "follow";
  const paymentHint = () =>
    t(
      paymentMode() === "ask"
        ? "settings.approvals.payment.ask.hint"
        : "settings.approvals.payment.follow.hint",
    );
  const paymentOptions = createMemo(() => [
    { value: "ask", label: t("settings.approvals.payment.ask") },
    { value: "follow", label: t("settings.approvals.payment.follow") },
  ]);

  async function writePayment(enabled: boolean) {
    setPaymentError(null);
    setTogglingPayment(true);
    let saved = false;
    try {
      saved = await props.onToggleException(PAYMENTS_ID, enabled);
    } catch {
      saved = false;
    } finally {
      setTogglingPayment(false);
    }
    if (!saved) setPaymentError("settings.approvals.payment.error");
  }

  function choosePayment(value: string) {
    if (props.busy || togglingPayment()) return;
    if (value === paymentMode()) return;
    if (value === "follow") {
      queueMicrotask(() => {
        document
          .getElementById("permission-choice-payment_confirmation")
          ?.focus({ preventScroll: true });
        setModal({ kind: "payment" });
      });
      return;
    }
    void writePayment(true);
  }

  // The effective review model is the Space's, not the reader's. A Member reads
  // the confirmed answer and is offered no control; an Admin may change it
  // after a confirmation that names the Space-wide consequence.
  const sourceLabel = (source: ReviewModelSource): string => {
    const label = SOURCE_LABEL[source];
    return label ? t(label) : source;
  };
  const effectiveName = () => {
    const current = props.reviewModelEffective;
    if (!current) return null;
    const known = props.models.find((model) => model.id === current.id);
    return known ? (known.display_name ?? known.name) : current.name;
  };
  const effectiveUnavailable = () =>
    props.reviewModelEffective !== null && props.autoReviewAvailable === false;
  const configuredDiffers = () =>
    props.reviewModelConfigured !== null &&
    props.reviewModelConfigured !== props.reviewModelEffective?.id;
  const currentLine = (): string | null => {
    const current = props.reviewModelEffective;
    if (!current) {
      return props.autoReviewAvailable === false ? null : t("settings.approvals.model.unreported");
    }
    const name = effectiveName() ?? current.name;
    return t("settings.approvals.model.effective", {
      name,
      source: sourceLabel(current.source),
    });
  };
  const modelWarning = (): string | null => {
    if (effectiveUnavailable()) return t("settings.approvals.model.unavailable");
    if (configuredDiffers()) {
      return t("settings.approvals.model.configured", {
        model: props.reviewModelConfigured ?? "",
      });
    }
    if (props.reviewModelEffective === null && props.autoReviewAvailable === false) {
      return t("settings.approvals.model.none");
    }
    return null;
  };
  const usableReviewModels = createMemo(() =>
    props.models
      .filter((model) => {
        const provider = props.providers.find((known) => known.id === model.provider);
        const scope = model.scope ?? provider?.scope ?? "space";
        if (scope === "personal" || provider?.scope === "personal") return false;
        return model.tools && modelUsable(model, props.providers);
      })
      .sort((left, right) =>
        (left.display_name ?? left.name).localeCompare(right.display_name ?? right.name),
      ),
  );
  const orphanReviewModel = () =>
    props.reviewModelConfigured !== null &&
    !usableReviewModels().some((model) => model.id === props.reviewModelConfigured)
      ? props.reviewModelConfigured
      : null;

  const modelOptions = createMemo(() => {
    const options = [
      { value: "", label: t("settings.approvals.model.follow") },
      ...usableReviewModels().map((model) => ({
        value: model.id,
        label: model.display_name ?? model.name,
      })),
    ];
    const orphan = orphanReviewModel();
    if (orphan !== null && !options.some((option) => option.value === orphan)) {
      options.push({
        value: orphan,
        label: t("settings.approvals.model.configured", { model: orphan }),
      });
    }
    return options;
  });
  const modelValue = () => props.reviewModelConfigured ?? "";
  const modelValueLabel = () =>
    modelOptions().find((option) => option.value === modelValue())?.label ?? modelValue();

  function chooseModel(value: string) {
    if (props.busy || modelSaving() || !props.account.is_admin) return;
    if (value === modelValue()) return;
    setModelError(null);
    const name =
      modelOptions().find((option) => option.value === value)?.label ??
      t("settings.approvals.model.follow");
    queueMicrotask(() => {
      document.getElementById("permission-choice-review_model")?.focus({ preventScroll: true });
      setModal({ kind: "model", value, name });
    });
  }

  async function writeModel(target: string | null) {
    setModelError(null);
    setModelSaving(true);
    let saved = false;
    try {
      saved = await props.onReviewModel(target);
    } catch {
      saved = false;
    } finally {
      setModelSaving(false);
    }
    if (!saved) setModelError("settings.approvals.model.error");
  }

  // Plain-language exceptions are the User's own words. The Ask list applies in
  // every mode; the Allow list only relaxes Auto review, so it reads as paused
  // under the other two modes and keeps any open draft for the return.
  const customExceptions = (effect: ExceptionEffect) =>
    props.approvalExceptions.filter(
      (exception) => exception.id !== PAYMENTS_ID && exception.effect === effect,
    );
  const customCount = () =>
    props.approvalExceptions.filter((exception) => exception.id !== PAYMENTS_ID).length;

  function draftText(effect: ExceptionEffect): string {
    return exceptionDrafts()[effect];
  }

  function setDraftText(effect: ExceptionEffect, text: string) {
    setExceptionDrafts((current) => ({ ...current, [effect]: text }));
  }

  function draftState(effect: ExceptionEffect) {
    const text = draftText(effect);
    const trimmed = text.trim();
    const length = Array.from(trimmed).length;
    const duplicate = customExceptions(effect).some((exception) => exception.text === trimmed);
    const conflict =
      effect === "allow" && customExceptions("ask").some((exception) => exception.text === trimmed);
    let key: MessageKey | null = null;
    if (duplicate) key = "settings.approvals.exceptions.duplicate";
    else if (conflict) key = "settings.approvals.exceptions.conflict";
    else if (length > TEXT_LIMIT) key = "settings.approvals.exceptions.tooLong";
    return { text, trimmed, length, key, valid: trimmed !== "" && key === null };
  }

  function openExceptionEditor(effect: ExceptionEffect) {
    if (props.busy || exceptionSaving()) return;
    if (customCount() >= EXCEPTION_LIMIT) {
      setExceptionError({ effect, key: "settings.approvals.exceptions.limitReached" });
      return;
    }
    setExceptionError(null);
    setEditingException(effect);
    queueMicrotask(() => exceptionInput?.focus());
  }

  function closeExceptionEditor(effect: ExceptionEffect) {
    setDraftText(effect, "");
    setEditingException((current) => (current === effect ? null : current));
    setExceptionError(null);
  }

  async function submitException(effect: ExceptionEffect) {
    const state = draftState(effect);
    if (!state.valid || props.busy || exceptionSaving()) return;
    setExceptionError(null);
    setExceptionSaving(true);
    let saved = false;
    try {
      saved = await props.onAddException(effect, state.trimmed);
    } catch {
      saved = false;
    } finally {
      setExceptionSaving(false);
    }
    if (saved) {
      setDraftText(effect, "");
      setEditingException((current) => (current === effect ? null : current));
    } else {
      setExceptionError({ effect, key: "settings.approvals.exceptions.addError" });
    }
  }

  async function removeException(exception: ApprovalExceptionView) {
    if (props.busy || removingException() !== null) return;
    setExceptionError(null);
    setRemovingException(exception.id);
    let removed = false;
    try {
      removed = await props.onRemoveException(exception.id);
    } catch {
      removed = false;
    } finally {
      setRemovingException(null);
    }
    setArmedException(null);
    if (!removed) {
      setExceptionError({
        effect: exception.effect === "allow" ? "allow" : "ask",
        key: "settings.approvals.exceptions.removeError",
      });
    }
  }

  const personalComputers = createMemo(() =>
    props.computers.filter(
      (computer) =>
        computer.owner === props.account.id &&
        (computer.kind === "local" || computer.kind === "ssh") &&
        isCurrentComputer(computer),
    ),
  );
  const visibleRuleCount = createMemo(() => groupRulesForDisplay(props.rules, props.bots).length);
  const ruleCountLine = () => {
    if (props.rulesStatus === "error") return t("settings.read.error");
    if (props.rulesStatus === "idle" || props.rulesStatus === "loading") {
      return t("common.loading");
    }
    const count = visibleRuleCount();
    if (count === 0) return t("settings.approvals.tools.hint");
    if (count === 1) return t("settings.approvals.tools.countOne");
    return t("settings.approvals.tools.count", { count });
  };

  function policyOf(computer: Computer): LocalExecutionPolicy {
    const draft = policyDraft();
    if (draft !== null && draft.computer === computer.id) return draft.policy;
    return recordedExecutionPolicy(computer);
  }

  const policyOptions = (computer: Computer) =>
    computer.kind === "ssh"
      ? [
          {
            value: "ask_every",
            label: t("settings.approvals.computers.policy.askEvery"),
          },
          {
            value: "allow",
            label: t("settings.approvals.computers.policy.allow"),
          },
        ]
      : [
          {
            value: "ask_every",
            label: t("settings.approvals.computers.policy.askEvery"),
          },
          {
            value: "ask_first",
            label: t("settings.approvals.computers.policy.askFirst"),
          },
          {
            value: "allow",
            label: t("settings.approvals.computers.policy.allow"),
          },
        ];

  function policyHint(computer: Computer): string {
    const policy = policyOf(computer);
    if (computer.kind === "ssh") {
      return policy === "allow"
        ? t("settings.approvals.computers.policy.sshAllow.hint")
        : t("settings.approvals.computers.policy.sshAskEvery.hint");
    }
    if (policy === "allow") return t("settings.approvals.computers.policy.allow.hint");
    if (policy === "ask_first") return t("settings.approvals.computers.policy.askFirst.hint");
    return t("settings.approvals.computers.policy.askEvery.hint");
  }

  async function choosePolicy(computer: Computer, policy: string) {
    const next = policy as LocalExecutionPolicy;
    if (props.busy || policyDraft()?.computer === computer.id || policyOf(computer) === next) {
      return;
    }
    setPolicyError(null);
    setPolicyDraft({ computer: computer.id, policy: next });
    let saved = false;
    try {
      saved = await props.onSetExecutionPolicy(computer, next);
    } catch {
      saved = false;
    }
    setPolicyDraft((current) => (current?.computer === computer.id ? null : current));
    if (!saved) setPolicyError("settings.approvals.computers.policy.error");
  }

  // Only this page's own writes block leaving it. The Space's shared busy
  // flag also covers list reads, which must never trap a close.
  const saving = () =>
    modeDraft() !== null ||
    modelSaving() ||
    togglingPayment() ||
    exceptionSaving() ||
    removingException() !== null ||
    policyDraft() !== null;

  const dirty = () => draftText("ask").trim() !== "" || draftText("allow").trim() !== "";

  // The shell owns the discard confirmation for Back, Escape, Close, and section
  // changes. It only needs to know whether anything would be lost and whether a
  // write still owns the page.
  createEffect(
    () => ({
      report: props.onDraftChange,
      state: { draft: dirty(), saving: saving(), tools: toolsState() },
    }),
    ({ report, state }) => {
      report?.({
        dirty: state.draft || state.tools.dirty,
        saving: state.saving || state.tools.saving,
        ...(state.tools.ruleDirty ? { ruleDirty: true } : {}),
      });
    },
  );

  // One temporary layer at a time: a picker, a confirmation dialog, or an armed
  // removal. The phone's shell turns a Back press into one layer close.
  createEffect(
    () => ({
      open: openChoice() !== null || modal() !== null || armedException() !== null || toolsLayer(),
      report: props.onLayerChange,
    }),
    ({ open, report }) => {
      report?.(open);
    },
  );

  // After the User confirms discarding, every draft and armed control returns to
  // its safe state. The shell's confirmation owns the words.
  createEffect(
    () => ({ token: Number(props.discardToken ?? 0), form: toolsForm() }),
    ({ token, form }, previous) => {
      if (previous === undefined) return;
      if (token === previous.token) return;
      setExceptionDrafts({ ask: "", allow: "" });
      setEditingException(null);
      setExceptionError(null);
      setArmedException(null);
      setModal(null);
      setApprovalError(null);
      setPaymentError(null);
      setModelError(null);
      setPolicyError(null);
      form.reset();
    },
  );

  // The shell moves the page between the permissions list and the tool rules.
  // Returning hands the keyboard back to the entry that opened them.
  createEffect(
    () => ({ open: props.toolsOpen, form: toolsForm() }),
    ({ open, form }, previous) => {
      if (previous === undefined) return;
      if (open === previous.open) return;
      if (!open) {
        setToolsState({ dirty: false, saving: false });
        setToolsLayer(false);
        form.reset();
        queueMicrotask(() => {
          manageButton?.focus({ preventScroll: true });
        });
      }
    },
  );

  createEffect(
    () => props.shown,
    (shown) => {
      if (shown) return;
      setApprovalError(null);
      setPaymentError(null);
      setModelError(null);
      setPolicyError(null);
      setModal(null);
      setArmedException(null);
      setExceptionError(null);
    },
  );

  function choiceLayer(name: string, open: boolean) {
    if (open) {
      setArmedException(null);
      setModal(null);
      setOpenChoice(name);
      return;
    }
    setOpenChoice((current) => (current === name ? null : current));
  }

  function exceptionBox(effect: ExceptionEffect) {
    const allow = effect === "allow";
    const paused = allow && !isAuto();
    const exceptions = () => customExceptions(effect);
    if (paused && exceptions().length === 0 && draftText(effect).trim() === "") return null;
    const draft = () => draftState(effect);
    const editorOpen = () => !paused && editingException() === effect;
    const keptDraft = () => (!editorOpen() ? draftText(effect).trim() : "");
    const clientError = () => (editorOpen() ? draft().key : null);
    const serverError = () => {
      const error = exceptionError();
      return error !== null && error.effect === effect ? error.key : null;
    };
    const tip = () => {
      const error = clientError();
      if (error !== null) return t(error);
      if (draft().length >= TEXT_LIMIT - 25) {
        return t("settings.approvals.exceptions.count", { count: draft().length });
      }
      return t(
        allow ? "settings.approvals.exceptions.allowHint" : "settings.approvals.exceptions.askHint",
      );
    };
    return (
      <div class={`approvals-box approvals-exceptions${paused ? " approvals-box--paused" : ""}`}>
        <div class="approvals-box__head">
          <span
            class={`approvals-medal ${allow ? "approvals-medal--allow" : "approvals-medal--ask"}`}
            aria-hidden="true"
          >
            <Show when={allow} fallback={<span class="approvals-medal__pause" />}>
              <Icon name="check" size="sm" />
            </Show>
          </span>
          <span class="approvals-box__title">
            {t(
              allow
                ? "settings.approvals.exceptions.allow.title"
                : "settings.approvals.exceptions.ask.title",
            )}
          </span>
          <Show when={paused}>
            <span class="approvals-box__state">{t("settings.approvals.exceptions.paused")}</span>
          </Show>
        </div>
        <For each={exceptions()}>
          {(exception) => {
            let removeButton: HTMLButtonElement | undefined;
            const removing = () => removingException() === exception.id;
            return (
              <div class="approvals-rule-row" aria-busy={removing() ? "true" : undefined}>
                <span class="approvals-rule-row__text">{exception.text}</span>
                <Show when={armedException() !== exception.id}>
                  <IconButton
                    ref={(element) => {
                      removeButton = element;
                    }}
                    icon="x"
                    size="sm"
                    label={t("settings.approvals.exceptions.remove")}
                    tone="danger-hover"
                    disabled={props.busy || removingException() !== null}
                    onClick={() => {
                      setModal(null);
                      setArmedException(exception.id);
                    }}
                  />
                </Show>
                <InlineConfirm
                  armed={armedException() === exception.id}
                  hiddenTrigger
                  label={t("settings.approvals.exceptions.remove")}
                  confirmLabel={t("settings.approvals.exceptions.removeConfirm")}
                  hint={t(
                    allow
                      ? "settings.approvals.exceptions.removeAllowHint"
                      : "settings.approvals.exceptions.removeAskHint",
                  )}
                  disabled={props.busy || removing()}
                  working={removing()}
                  fallback={() => removeButton}
                  onArm={() => setArmedException(exception.id)}
                  onCancel={() => setArmedException(null)}
                  onConfirm={() => removeException(exception)}
                />
              </div>
            );
          }}
        </For>
        <Show when={keptDraft()}>
          {(text) => (
            <div class="approvals-rule-row approvals-rule-row--draft">
              <span class="approvals-rule-row__text">{text()}</span>
              <span class="approvals-row__hint">{t("settings.approvals.exceptions.draft")}</span>
            </div>
          )}
        </Show>
        <Show
          when={!paused}
          fallback={
            <p class="approvals-box__assist">
              {t("settings.approvals.exceptions.allow.pausedHint")}
            </p>
          }
        >
          <Show
            when={editorOpen()}
            fallback={
              <button
                type="button"
                class="approvals-add"
                aria-label={`${t("settings.approvals.exceptions.add")}: ${t(
                  allow
                    ? "settings.approvals.exceptions.allow.title"
                    : "settings.approvals.exceptions.ask.title",
                )}`}
                onClick={() => openExceptionEditor(effect)}
              >
                <Icon name="plus" size="sm" />
                {t("settings.approvals.exceptions.add")}
              </button>
            }
          >
            <form
              class="approvals-editor"
              onSubmit={(event) => {
                event.preventDefault();
                void submitException(effect);
              }}
            >
              <textarea
                class="approvals-editor__input"
                name={`approval_exception_${effect}`}
                rows={2}
                spellcheck={false}
                aria-label={t(
                  allow
                    ? "settings.approvals.exceptions.allow.title"
                    : "settings.approvals.exceptions.ask.title",
                )}
                aria-describedby={`approval-exception-tip-${effect}`}
                aria-invalid={clientError() !== null ? "true" : undefined}
                placeholder={t(
                  allow
                    ? "settings.approvals.exceptions.placeholder.allow"
                    : "settings.approvals.exceptions.placeholder.ask",
                )}
                disabled={props.busy || exceptionSaving()}
                ref={(element) => {
                  exceptionInput = element;
                  if (element.value !== draft().text) element.value = draft().text;
                }}
                onInput={(event) => {
                  setDraftText(effect, event.currentTarget.value);
                  setExceptionError(null);
                }}
                onKeyDown={(event) => {
                  // The Settings layer owns Escape and its draft confirmation.
                  if (event.isComposing || event.keyCode === 229) return;
                  if (event.key === "Enter" && !event.shiftKey) {
                    event.preventDefault();
                    void submitException(effect);
                  }
                }}
              />
              <div class="approvals-editor__foot">
                <span
                  id={`approval-exception-tip-${effect}`}
                  class={`approvals-editor__tip${clientError() !== null ? " is-error" : ""}`}
                >
                  {tip()}
                </span>
                <Button
                  variant="quiet"
                  size="sm"
                  disabled={exceptionSaving()}
                  onClick={() => closeExceptionEditor(effect)}
                >
                  {t("common.cancel")}
                </Button>
                <Button
                  variant="primary"
                  size="sm"
                  type="submit"
                  disabled={props.busy || exceptionSaving() || !draft().valid}
                >
                  {t("settings.approvals.exceptions.save")}
                </Button>
              </div>
            </form>
          </Show>
        </Show>
        <Show when={serverError()}>
          {(key) => (
            <p class="approvals-error" role="alert">
              {t(key())}
            </p>
          )}
        </Show>
      </div>
    );
  }

  // The tools page reports its own draft/saving/layer state; the section folds
  // it together with the exception draft so the shell sees one page.
  return (
    <Show when={props.shown}>
      <section class="settings-section approvals-section">
        <h2 class="settings-section__title">{t("settings.section.approvals")}</h2>
        <Show when={!props.toolsOpen}>
          <div class="approvals-page">
            <section
              class="approvals-group approvals-mode-group"
              aria-labelledby="approvals-mode-title"
            >
              <header class="approvals-intro">
                <h3 id="approvals-mode-title">{t("settings.approvals.mode.title")}</h3>
              </header>
              <div class="approvals-box approvals-modes">
                <div role="radiogroup" aria-label={t("settings.approvals.mode.title")}>
                  <For each={MODE_ORDER}>
                    {(mode) => (
                      <Radio
                        name="approval_mode"
                        value={mode}
                        checked={activeMode() === mode}
                        disabled={props.busy || modeDraft() !== null}
                        ariaLabel={t(MODE_COPY[mode].label)}
                        class="approvals-row approvals-mode"
                        onChange={() => void chooseMode(mode)}
                      >
                        <span class="approvals-row__copy">
                          <span class="approvals-row__label">{t(MODE_COPY[mode].label)}</span>
                          <span class="approvals-row__hint">{t(MODE_COPY[mode].hint)}</span>
                        </span>
                      </Radio>
                    )}
                  </For>
                </div>
                <div class="approvals-row">
                  <span class="approvals-row__copy">
                    <span class="approvals-row__label">
                      {t("settings.approvals.payment.title")}
                    </span>
                    <span class="approvals-row__hint">{paymentHint()}</span>
                  </span>
                  <PermissionChoice
                    label={t("settings.approvals.payment.title")}
                    name="payment_confirmation"
                    value={paymentMode()}
                    options={paymentOptions()}
                    disabled={props.busy || togglingPayment()}
                    onChange={choosePayment}
                    onOpenChange={(open) => choiceLayer("payment", open)}
                  />
                </div>
              </div>
              <Show when={isAuto()}>
                <div class="approvals-box approvals-model-box">
                  <div class="approvals-row approvals-model">
                    <span class="approvals-row__label">{t("settings.approvals.model.title")}</span>
                    <Show
                      when={props.account.is_admin}
                      fallback={<span class="approvals-readonly">{modelValueLabel()}</span>}
                    >
                      <PermissionChoice
                        label={t("settings.approvals.model.select")}
                        name="review_model"
                        value={modelValue()}
                        options={modelOptions()}
                        disabled={props.busy || modelSaving()}
                        note={
                          props.soloLocal ? undefined : t("settings.approvals.model.spaceScope")
                        }
                        onChange={chooseModel}
                        onOpenChange={(open) => choiceLayer("model", open)}
                      />
                    </Show>
                  </div>
                  <Show when={currentLine()}>
                    {(line) => (
                      <p class="approvals-model__effective" role="status">
                        {line()}
                      </p>
                    )}
                  </Show>
                  <p class="approvals-model__hint">{t("settings.approvals.auto.fallbackHint")}</p>
                </div>
              </Show>
              <Show when={isAuto() && modelWarning()}>
                {(warning) => (
                  <Banner tone="warning" class="approvals-banner">
                    {warning()}
                  </Banner>
                )}
              </Show>
              <Show when={approvalError()}>
                {(key) => (
                  <p class="approvals-error" role="alert">
                    {t(key())}
                  </p>
                )}
              </Show>
              <Show when={paymentError()}>
                {(key) => (
                  <p class="approvals-error" role="alert">
                    {t(key())}
                  </p>
                )}
              </Show>
              <Show when={modelError()}>
                {(key) => (
                  <p class="approvals-error" role="alert">
                    {t(key())}
                  </p>
                )}
              </Show>
              <p class="approvals-group__note">{t("settings.approvals.alwaysAskNote")}</p>
            </section>

            <Show when={personalComputers().length > 0}>
              <section class="approvals-group" aria-labelledby="approvals-computers-title">
                <header class="approvals-intro">
                  <h3 id="approvals-computers-title">{t("settings.approvals.computers.title")}</h3>
                  <p
                    class="approvals-group__note"
                    role="status"
                    aria-live="polite"
                    aria-atomic="true"
                  >
                    {t(RELATION_COPY[activeMode()])}
                  </p>
                </header>
                <div class="approvals-box approvals-devices">
                  <For each={personalComputers()}>
                    {(computer) => {
                      const name = () => computerDisplayName(computer, props.computers);
                      const policy = () => policyOf(computer);
                      const openLabel = () =>
                        t("settings.approvals.computers.policyLabel", { name: name() });
                      return (
                        <div class="approvals-row approvals-device">
                          <button
                            type="button"
                            class="approvals-device__front"
                            onClick={() => props.onOpenComputer(computer.id)}
                          >
                            <Icon
                              name={computer.kind === "ssh" ? "server" : "monitor"}
                              size="sm"
                              class="approvals-device__icon"
                            />
                            <span class="approvals-row__copy">
                              <span class="approvals-row__label">{name()}</span>
                              <span class="approvals-row__hint approvals-device__status">
                                <span
                                  class={`approvals-dot${computer.online ? "" : " is-off"}`}
                                  aria-hidden="true"
                                />
                                {computer.online ? t("chat.online") : t("chat.offline")} ·{" "}
                                {t(
                                  computer.kind === "ssh"
                                    ? "settings.approvals.computers.kind.ssh"
                                    : "settings.approvals.computers.kind.local",
                                )}
                              </span>
                            </span>
                          </button>
                          <PermissionChoice
                            label={openLabel()}
                            name={`execution_policy_${computer.id}`}
                            value={policy()}
                            options={policyOptions(computer)}
                            disabled={props.busy || policyDraft()?.computer === computer.id}
                            note={policyHint(computer)}
                            onChange={(value) => void choosePolicy(computer, value)}
                            onOpenChange={(open) => choiceLayer(`policy:${computer.id}`, open)}
                          />
                          <IconButton
                            icon="more"
                            size="sm"
                            label={t("settings.approvals.computers.openFor", { name: name() })}
                            onClick={() => props.onOpenComputer(computer.id)}
                          />
                        </div>
                      );
                    }}
                  </For>
                </div>
                <Show when={policyError()}>
                  {(key) => (
                    <p class="approvals-error" role="alert">
                      {t(key())}
                    </p>
                  )}
                </Show>
              </section>
            </Show>

            <section class="approvals-group" aria-labelledby="approvals-exceptions-title">
              <header class="approvals-intro">
                <h3 id="approvals-exceptions-title">{t("settings.approvals.group.exceptions")}</h3>
                <p class="approvals-group__note">
                  {t("settings.approvals.exceptions.description")}
                </p>
              </header>
              {exceptionBox("ask")}
              {exceptionBox("allow")}
            </section>

            <section class="approvals-group" aria-labelledby="approvals-tools-title">
              <h3 class="sr-only" id="approvals-tools-title">
                {t("settings.approvals.tools.row")}
              </h3>
              <div class="approvals-box">
                <div
                  class={`approvals-row approvals-row--link${
                    props.rulesStatus === "ready" && visibleRuleCount() === 0 ? " is-empty" : ""
                  }`}
                >
                  <span class="approvals-row__copy">
                    <span class="approvals-row__label">{t("settings.approvals.tools.row")}</span>
                    <span class="approvals-row__hint">{ruleCountLine()}</span>
                  </span>
                  <Button
                    ref={(element) => {
                      manageButton = element;
                    }}
                    variant="soft"
                    size="sm"
                    onClick={props.onOpenTools}
                  >
                    {t("settings.approvals.tools.manage")}
                  </Button>
                </div>
              </div>
            </section>
          </div>
        </Show>

        <Show when={props.toolsOpen}>
          <ToolsPermissions
            rules={props.rules}
            rulesStatus={props.rulesStatus}
            bots={props.bots}
            computers={props.computers}
            users={props.users}
            account={props.account}
            busy={props.busy}
            form={toolsForm()}
            onAddRule={props.onAddRule}
            onRemoveRules={props.onRemoveRules}
            onRefreshRules={props.onRefreshRules}
            onOpenComputers={props.onOpenComputers}
            onState={setToolsState}
            onLayerChange={setToolsLayer}
            discardToken={props.discardToken}
          />
        </Show>

        <Show when={modal()?.kind === "payment"}>
          <ConfirmDialog
            title={t("settings.approvals.payment.confirmTitle")}
            message={t("settings.approvals.payment.confirmBody")}
            confirmLabel={t("settings.approvals.payment.confirm")}
            cancelLabel={t("common.cancel")}
            busy={togglingPayment()}
            onConfirm={() => {
              setModal(null);
              void writePayment(false);
            }}
            onCancel={() => setModal(null)}
          />
        </Show>
        <Show when={modelLayer()}>
          {(model) => (
            <ConfirmDialog
              title={t("settings.approvals.model.confirmTitle")}
              message={
                model().value === ""
                  ? t("settings.approvals.model.confirmDefault")
                  : t("settings.approvals.model.confirmModel", {
                      model: model().name,
                    })
              }
              confirmLabel={t("settings.approvals.model.confirm")}
              cancelLabel={t("common.cancel")}
              busy={modelSaving()}
              onConfirm={() => {
                const target = model().value;
                setModal(null);
                void writeModel(target === "" ? null : target);
              }}
              onCancel={() => setModal(null)}
            />
          )}
        </Show>
      </section>
    </Show>
  );
}
