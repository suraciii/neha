import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import type {
  Account,
  ApprovalMode,
  Bot,
  Computer,
  EffectiveReviewModel,
  LocalExecutionPolicy,
  Model,
  ReviewModelSource,
  Rule,
  User,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { computerDisplayName } from "@/shared/lib/computers";
import { type DisplayedRuleItem, groupRulesForDisplay, presentRuleItem } from "@/shared/lib/tools";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DetailRow from "@/shared/ui/DetailRow";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Radio from "@/shared/ui/Radio";
import type { SettingsReadStatus } from "../../model/store";
import "./SettingsGroup.css";
import "./ApprovalsSection.css";

const APPROVAL_CHOICES: Record<
  ApprovalMode,
  {
    label: MessageKey;
    /** One sentence that answers "what happens now" for this mode. */
    hint: MessageKey;
    icon: IconName;
  }
> = {
  standard: {
    label: "settings.approvals.standard",
    hint: "settings.approvals.standard.hint",
    icon: "shield",
  },
  never_ask: {
    label: "settings.approvals.neverAsk",
    hint: "settings.approvals.neverAsk.hint",
    icon: "pause",
  },
  auto: {
    label: "settings.approvals.auto",
    hint: "settings.approvals.auto.hint",
    icon: "eye",
  },
};
const APPROVAL_ORDER: ApprovalMode[] = ["standard", "never_ask", "auto"];

const SOURCE_LABEL: Record<ReviewModelSource, MessageKey> = {
  space: "settings.approvals.source.space",
  config: "settings.approvals.source.config",
  default: "settings.approvals.source.default",
  personal: "settings.approvals.source.personal",
};

// What each Local Computer's execution policy means here, in the words the
// Personal Computers detail uses, so the summary and the page it opens speak
// the same language. A legacy Disabled record is folded to Ask every time by
// the Space before it reaches the client.
const POLICY_HINT: Record<LocalExecutionPolicy, MessageKey> = {
  allow: "settings.approvals.computers.policy.allow",
  ask_first: "settings.approvals.computers.policy.askFirst",
  ask_every: "settings.approvals.computers.policy.askEvery",
};

// A Bot's rules one click away when the list is long or there are several
// Bots. The summary is a real button so the whole row opens by pointer or
// keyboard.
function RuleFold(props: {
  name: string;
  count: string;
  open: boolean;
  onToggle: () => void;
  children: JSX.Element;
}) {
  const id = createUniqueId();
  return (
    <div class={`settings-fold${props.open ? " settings-fold--open" : ""}`}>
      <button
        class="settings-fold__summary"
        type="button"
        aria-expanded={props.open ? "true" : "false"}
        aria-controls={id}
        onClick={props.onToggle}
      >
        <span class="settings-fold__text">
          <span class="settings-fold__label">{props.name}</span>
        </span>
        <span class="settings-fold__value">
          <span>{props.count}</span>
          <Icon name="chevron-down" size="sm" />
        </span>
      </button>
      <Show when={props.open}>
        <div class="settings-fold__body" id={id}>
          {props.children}
        </div>
      </Show>
    </div>
  );
}

export default function ApprovalsSection(props: {
  shown: boolean;
  account: Account;
  busy: boolean;
  approvalMode: ApprovalMode;
  autoReviewAvailable: boolean | null;
  reviewModelConfigured: string | null;
  reviewModelEffective: EffectiveReviewModel | null;
  // The Space's Models, so the effective review Model reads by its display
  // name rather than the Provider's raw identifier.
  models: Model[];
  computers: Computer[];
  bots: Bot[];
  users: User[];
  rules: Rule[];
  rulesStatus: SettingsReadStatus;
  onApprovalMode: (mode: ApprovalMode) => Promise<boolean>;
  /** Opens Space → Models, the one place the Space's review Model is chosen. */
  onOpenReviewModel: () => void;
  /** Opens the owning Computer's detail page, the one place its policy is set. */
  onOpenComputer: (computer: string) => void;
  onRefreshRules: () => Promise<void>;
  onRemoveRules: (rules: string[]) => Promise<boolean>;
}) {
  const [approvalError, setApprovalError] = createSignal<MessageKey | null>(null);
  const [removingRule, setRemovingRule] = createSignal<string | null>(null);
  const [ruleError, setRuleError] = createSignal<MessageKey | null>(null);
  const [armedRule, setArmedRule] = createSignal<string | null>(null);
  const [openGroups, setOpenGroups] = createSignal<Record<string, boolean>>({});

  let approvalGroup: HTMLDivElement | undefined;

  const hintOf = (mode: ApprovalMode) =>
    mode === "auto" && props.autoReviewAvailable === false
      ? t("settings.approvals.unavailable")
      : t(APPROVAL_CHOICES[mode].hint);

  async function chooseApprovalMode(mode: ApprovalMode) {
    setApprovalError(null);
    let saved = false;
    try {
      saved = await props.onApprovalMode(mode);
    } catch {
      saved = false;
    }
    setApprovalError(saved ? null : "settings.approvals.error");
    if (!saved && approvalGroup) {
      // The browser already moved the native radio. Put the group back on the
      // mode the server confirmed, so a refused write cannot look applied.
      for (const input of approvalGroup.querySelectorAll<HTMLInputElement>(
        'input[name="approval_mode"]',
      )) {
        input.checked = input.value === props.approvalMode;
      }
    }
  }

  // The review Model is chosen in Space → Models; this row only reports the
  // Model that really reviews and where the choice came from.
  const sourceLabel = (source: ReviewModelSource): string => {
    const label = SOURCE_LABEL[source];
    return label ? t(label) : source;
  };
  // The effective Model carries the provider's raw name; resolve the id
  // against the list the picker shows and fall back to the server's name only
  // when the Model is unknown.
  const effectiveName = () => {
    const current = props.reviewModelEffective;
    if (!current) return null;
    const known = props.models.find((model) => model.id === current.id);
    return known ? (known.display_name ?? known.name) : current.name;
  };
  // A configured Model still counts as effective when its Provider key or
  // runtime is absent; the availability note belongs beside that line, not
  // into a "no review model configured" banner.
  const effectiveUnavailable = () =>
    props.reviewModelEffective !== null && props.autoReviewAvailable === false;

  // A recorded choice that differs from the Model that really reviews is
  // unusable: the fallback must not look like the choice.
  const configuredDiffers = () =>
    props.reviewModelConfigured !== null &&
    props.reviewModelConfigured !== props.reviewModelEffective?.id;

  // The review Model only acts under Auto review, so the row shows exactly
  // then: a Standard or Minimal prompts reader never meets a Model that is
  // not reviewing anything.
  const showModel = () => props.approvalMode === "auto";

  const currentLine = (): string | null => {
    const current = props.reviewModelEffective;
    if (!current) {
      return props.autoReviewAvailable === false ? null : t("settings.approvals.model.unreported");
    }
    return t("settings.approvals.model.effective", {
      name: effectiveName() ?? current.name,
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

  createEffect(
    () => props.shown,
    (shown) => {
      if (!shown) {
        setApprovalError(null);
        setRemovingRule(null);
        setRuleError(null);
        setArmedRule(null);
      }
    },
  );

  const localComputers = createMemo(() =>
    props.computers.filter(
      (computer) => computer.owner === props.account.id && computer.kind === "local",
    ),
  );

  // The record's confirmed policy; a record without one shows the Space's
  // folded default. The Personal Computers detail is where it changes.
  function executionPolicyOf(computer: Computer): LocalExecutionPolicy {
    return computer.execution_policy ?? "ask_first";
  }

  // One group per Bot that has rules, in the order the roster lists them; a
  // Bot that left the roster still keeps its group under its identifier.
  const botGroups = createMemo(() => {
    const byBot = new Map<string, Rule[]>();
    for (const rule of props.rules) {
      const known = byBot.get(rule.bot);
      if (known) known.push(rule);
      else byBot.set(rule.bot, [rule]);
    }
    const order: string[] = [];
    for (const bot of props.bots) {
      if (byBot.has(bot.id) && !order.includes(bot.id)) order.push(bot.id);
    }
    for (const id of [...byBot.keys()].sort()) {
      if (!order.includes(id)) order.push(id);
    }
    return order.map((id) => ({
      id,
      name: props.bots.find((known) => known.id === id)?.name ?? id,
      items: groupRulesForDisplay(byBot.get(id) ?? [], props.bots),
    }));
  });

  const groupIsOpen = (id: string, index: number) => openGroups()[id] ?? index === 0;
  function toggleGroup(id: string, index: number) {
    setOpenGroups((current) => ({
      ...current,
      [id]: !(current[id] ?? index === 0),
    }));
  }

  const ruleItemKey = (item: DisplayedRuleItem) => item.ruleIds.join("|");
  const presentationOf = (item: DisplayedRuleItem) =>
    presentRuleItem(item, {
      bots: props.bots,
      computers: props.computers,
      users: props.users,
      accountId: props.account.id,
    });
  const ruleCountLabel = (count: number) =>
    t(count === 1 ? "settings.approvals.rules.count.one" : "settings.approvals.rules.count.other", {
      count,
    });

  async function removeItem(item: DisplayedRuleItem) {
    if (props.busy || removingRule() !== null) return;
    setRuleError(null);
    setRemovingRule(ruleItemKey(item));
    let removed = false;
    try {
      removed = await props.onRemoveRules(item.ruleIds);
    } catch {
      removed = false;
    } finally {
      setRemovingRule(null);
    }
    setArmedRule(null);
    if (!removed) setRuleError("settings.approvals.rules.removeError");
  }

  const removeConfirmLabel = (item: DisplayedRuleItem) =>
    t(
      item.kind === "single"
        ? "settings.approvals.rules.remove"
        : "settings.approvals.rules.removeFamily",
    );
  const removeConfirmHint = (item: DisplayedRuleItem) =>
    t(
      item.kind === "single"
        ? "settings.approvals.rules.removeHint"
        : "settings.approvals.rules.removeFamilyHint",
    );

  function ruleRow(item: DisplayedRuleItem) {
    const rule = item.rule;
    const key = ruleItemKey(item);
    const pending = () => removingRule() === key;
    const text = () => presentationOf(item);
    let removeButton: HTMLButtonElement | undefined;
    return (
      <div class="row approvals-rule" aria-busy={pending() ? "true" : undefined}>
        <span class={`chip chip--${rule.effect}`}>{t(`bot.rules.effect.${rule.effect}`)}</span>
        <span class="row__text">
          <span class={rule.server ? "row__name mono" : "row__name"}>{text().label}</span>
          <Show when={text().author}>
            {(author) => (
              <span class="row__meta">
                {t("settings.approvals.rules.author", { name: author() })}
              </span>
            )}
          </Show>
          <Show when={pending()}>
            <span class="row__meta">{t("settings.approvals.rules.removing")}</span>
          </Show>
        </span>
        <Show when={armedRule() !== key}>
          <IconButton
            ref={(element) => {
              removeButton = element;
            }}
            icon="x"
            label={text().removeLabel}
            class="row__remove"
            disabled={props.busy || removingRule() !== null}
            onClick={() => setArmedRule(key)}
          />
        </Show>
        <InlineConfirm
          armed={armedRule() === key}
          hiddenTrigger
          label={text().removeLabel}
          confirmLabel={removeConfirmLabel(item)}
          hint={removeConfirmHint(item)}
          disabled={props.busy || pending()}
          working={pending()}
          fallback={() => removeButton}
          onArm={() => setArmedRule(key)}
          onCancel={() => setArmedRule(null)}
          onConfirm={() => removeItem(item)}
        />
      </div>
    );
  }

  return (
    <Show when={props.shown}>
      <section class="settings-section">
        <h2 class="settings-section__title">{t("settings.section.approvals")}</h2>

        <div class="settings-group">
          <h3 class="settings-group__title">{t("settings.approvals.mode.title")}</h3>
          <div
            ref={approvalGroup}
            class="rows"
            role="radiogroup"
            aria-label={t("settings.approvals.mode.title")}
          >
            <For each={APPROVAL_ORDER}>
              {(mode) => (
                <Radio
                  class="row settings-choice"
                  name="approval_mode"
                  value={mode}
                  checked={props.approvalMode === mode}
                  disabled={props.busy}
                  onChange={() => void chooseApprovalMode(mode)}
                >
                  <span class="settings-choice__icon">
                    <Icon name={APPROVAL_CHOICES[mode].icon} size="sm" />
                  </span>
                  <span class="row__text">
                    <span class="row__name">{t(APPROVAL_CHOICES[mode].label)}</span>
                    <span class="row__meta">{hintOf(mode)}</span>
                  </span>
                </Radio>
              )}
            </For>
          </div>
          <Show when={approvalError()}>{(key) => <Banner tone="error">{t(key())}</Banner>}</Show>

          <Show when={showModel()}>
            <DetailRow
              label={t("settings.approvals.model.title")}
              note={t("settings.approvals.model.spaceScope")}
              class="detail-row--inline approvals-model"
            >
              <span class="approvals-model__value">{currentLine()}</span>
              <Show when={props.account.is_admin}>
                <Button variant="quiet" size="sm" onClick={props.onOpenReviewModel}>
                  {t("settings.approvals.model.open")}
                </Button>
              </Show>
            </DetailRow>
            <Show when={modelWarning()}>{(text) => <Banner tone="warning">{text()}</Banner>}</Show>
          </Show>
        </div>

        <Show when={localComputers().length > 0}>
          <div class="settings-group">
            <h3 class="settings-group__title">{t("settings.approvals.computers.title")}</h3>
            <p class="settings-group__note">{t("settings.approvals.computers.note")}</p>
            <div class="rows">
              <For each={localComputers()}>
                {(computer) => {
                  const name = () => computerDisplayName(computer, props.computers);
                  return (
                    <div class="row approvals-computer">
                      <span class="row__text">
                        <span class="row__name approvals-computer__name">
                          {name()}
                          <span class="approvals-computer__state">
                            {" "}
                            · {t(computer.online ? "chat.online" : "chat.offline")}
                          </span>
                        </span>
                        <span class="row__meta approvals-computer__hint">
                          {t(POLICY_HINT[executionPolicyOf(computer)])}
                        </span>
                      </span>
                      <Button
                        variant="quiet"
                        size="sm"
                        onClick={() => props.onOpenComputer(computer.id)}
                      >
                        {t("settings.approvals.computers.open")}
                      </Button>
                    </div>
                  );
                }}
              </For>
            </div>
          </div>
        </Show>

        <div class="settings-group">
          <h3 class="settings-group__title">{t("settings.approvals.rules.title")}</h3>
          <Show when={props.rulesStatus === "error"}>
            <Banner
              tone="error"
              retryLabel={t("common.retry")}
              onRetry={() => void props.onRefreshRules()}
            >
              {t("settings.read.error")}
            </Banner>
          </Show>
          <Show
            when={props.rules.length > 0}
            fallback={
              <Show
                when={props.rulesStatus === "ready"}
                fallback={
                  <Show when={props.rulesStatus !== "error"}>
                    <p class="rows__empty">{t("common.loading")}</p>
                  </Show>
                }
              >
                <p class="rows__empty">{t("settings.approvals.rules.empty")}</p>
              </Show>
            }
          >
            <div class="approvals-rules">
              <For each={botGroups()}>
                {(group, index) => (
                  <Show
                    when={!(botGroups().length === 1 && group.items.length <= 5)}
                    fallback={
                      <div class="approvals-rules__bot">
                        <h4 class="approvals-rules__bot-name">{group.name}</h4>
                        <div class="rows">
                          <For each={group.items}>{(item) => ruleRow(item)}</For>
                        </div>
                      </div>
                    }
                  >
                    <RuleFold
                      name={group.name}
                      count={ruleCountLabel(group.items.length)}
                      open={groupIsOpen(group.id, index())}
                      onToggle={() => toggleGroup(group.id, index())}
                    >
                      <div class="rows">
                        <For each={group.items}>{(item) => ruleRow(item)}</For>
                      </div>
                    </RuleFold>
                  </Show>
                )}
              </For>
            </div>
          </Show>
          <Show when={ruleError()}>{(key) => <Banner tone="error">{t(key())}</Banner>}</Show>
        </div>
      </section>
    </Show>
  );
}
