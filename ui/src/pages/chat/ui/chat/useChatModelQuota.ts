import { createEffect, createMemo, createSignal, onCleanup, untrack } from "solid-js";
import type {
  ComputerCapability,
  ProviderScope,
  QuotaStatusResult,
  ThinkingLevel,
} from "@/shared/api";
import { computerComputeSupported } from "@/shared/api";
import { t } from "@/shared/i18n";
import { dismissQuotaBanner, isQuotaBannerDismissed } from "@/shared/lib/browser";
import { quotaFailureOf } from "@/shared/lib/errors";
import {
  type BotModelReadiness,
  botModelReadiness,
  botPersonalModelDisabled,
  classifyDeploymentCreditState,
  creditActionKind as creditActionKindFor,
  type DeploymentCreditScope,
  deploymentCreditGateOf,
  deploymentCreditScopeForBot,
  deploymentCreditScopeForGroup,
  isDeploymentModelBlocked,
  modelUsable,
  resolvedBotModel,
} from "@/shared/lib/models";
import { formatCredits, formatCreditsRemaining, formatMicroUsd } from "@/shared/lib/usage";
import type { ChatViewProps } from "./props";
import { templateSuggestionsFrom } from "./suggestions";

// A short disconnect keeps the existing in-flight send path; after this grace
// the composer knows the request cannot leave and keeps the draft instead.
const SEND_OFFLINE_GRACE_MS = 3_000;

// The Chat's Model, Hosted Compute, and quota projections: which Model the Bot
// resolves to, whether the Space allows Personal Models, the onboarding and
// readiness state the stream and composer share, and the one quota banner the
// Chat shows. A 1:1 Chat and a Group both read it; the hook owns the Space
// settings read and the quota refresh so the view stays a wiring shell.
export function useChatModelQuota(
  ports: ChatViewProps,
  options: { hasContent: () => boolean; focusComposer: () => void },
) {
  const { hasContent, focusComposer } = options;
  const unavailable = () => ports.team.chat()?.bot_usable === false;

  const [localQuotaStatus, setLocalQuotaStatus] = createSignal<QuotaStatusResult | null>(null);
  const quotaStatus = (): QuotaStatusResult | null => {
    const shared = ports.workspace.quotaStatus();
    return shared !== undefined ? shared : localQuotaStatus();
  };
  // Browser connectivity is reactive so a credit banner yields the moment the
  // device goes offline or the command socket drops.
  const [online, setOnline] = createSignal(
    typeof navigator === "undefined" ? true : navigator.onLine !== false,
  );
  if (typeof window !== "undefined") {
    const markOnline = () => setOnline(true);
    const markOffline = () => setOnline(false);
    window.addEventListener("online", markOnline);
    window.addEventListener("offline", markOffline);
    onCleanup(() => {
      window.removeEventListener("online", markOnline);
      window.removeEventListener("offline", markOffline);
    });
  }
  const connectionAvailable = (): boolean => {
    if (!online()) return false;
    const commands = ports.workspace.commands;
    if (typeof commands?.connectionState === "function") return commands.connectionState();
    if (typeof commands?.isConnected === "function") return commands.isConnected();
    return true;
  };
  const [offlineGraceElapsed, setOfflineGraceElapsed] = createSignal(false);
  createEffect(
    () => ({ online: online(), available: connectionAvailable() }),
    ({ online: isOnline, available }) => {
      setOfflineGraceElapsed(false);
      if (!isOnline || available) return;
      const timer = window.setTimeout(() => setOfflineGraceElapsed(true), SEND_OFFLINE_GRACE_MS);
      return () => window.clearTimeout(timer);
    },
  );
  const sendBlockedOffline = (): boolean =>
    !online() || (!connectionAvailable() && offlineGraceElapsed());
  const [computerCapability, setComputerCapability] = createSignal<ComputerCapability | null>(null);
  const quotaAccountId = () => ports.workspace.account().id;
  const quotaContext = () => ports.session.conversationId();
  const setDismissedQuotaKey = (key: string | null) => {
    if (!key) return;
    dismissQuotaBanner(quotaAccountId(), quotaContext(), key);
  };
  let quotaGeneration = 0;
  createEffect(
    () =>
      ports.workspace.quotaStatus() !== undefined
        ? null
        : ports.chrome.retiring() === true || ports.session.status() === "working"
          ? null
          : `${ports.session.conversationId()}:${ports.session.status()}`,
    (key, previous) => {
      if (
        key === null ||
        key === previous ||
        typeof ports.workspace.commands?.command !== "function"
      ) {
        return;
      }
      const generation = ++quotaGeneration;
      void Promise.resolve(ports.workspace.commands.command("quota_status"))
        .then((answer) => {
          if (generation === quotaGeneration && answer && typeof answer === "object") {
            setLocalQuotaStatus(answer);
          }
        })
        .catch(() => {
          // Older Spaces or offline states omit quota_status; keep chat uninterrupted.
        });
    },
  );
  createEffect(
    () =>
      ports.workspace.quotaStatus() === undefined || ports.chrome.retiring() === true
        ? null
        : ports.session.status(),
    (next, previous) => {
      if (previous === "working" && next !== null && next !== "working") {
        void ports.workspace.onRefreshQuotaStatus?.();
      }
    },
  );

  // Whether this Chat's Hosted Computer bills its running time, or whether the
  // Operator paused Hosted Compute. A billed Computer spends Deployment credit
  // and its owner's Space quota no matter which Model the Bot runs.
  createEffect(
    () => {
      if (ports.workspace.computerCapability() !== undefined) return false;
      const computer = ports.session.computer();
      return computer?.kind === "hosted" ? computer.id : null;
    },
    (id) => {
      if (id === false) return;
      if (id === null) {
        setComputerCapability(null);
        return;
      }
      let live = true;
      void Promise.resolve(ports.workspace.commands.command("computer_capabilities"))
        .then((answer) => {
          if (live && answer && typeof answer === "object") setComputerCapability(answer);
        })
        .catch(() => {
          // An older Space omits the Compute fields; the banner falls back to
          // the deployment credit it can still read.
        });
      return () => {
        live = false;
      };
    },
  );
  const resolvedComputerCapability = (): ComputerCapability | null => {
    const shared = ports.workspace.computerCapability();
    return shared !== undefined ? shared : computerCapability();
  };
  // A Hosted Computer runs on a Worker only when the Space supports Compute; a
  // process-local Hosted Computer has no Worker for the pause to stop.
  const hostedComputer = (): boolean =>
    ports.session.computer()?.kind === "hosted" &&
    computerComputeSupported(resolvedComputerCapability());
  // Whether this Computer bills its running time: only a Worker-backed Hosted
  // Computer at a rate above zero spends Deployment credit and the owner's
  // quota. The Compute pause has its own banner gate, so a pause alone does not
  // make it billed.
  const billedComputer = (): boolean => {
    const computer = ports.session.computer();
    if (computer === null || computer.kind !== "hosted") return false;
    const capability = resolvedComputerCapability();
    return (
      computerComputeSupported(capability) && (capability?.compute_rate_micro_usd_per_hour ?? 0) > 0
    );
  };
  // Hosted Compute belongs to the Computer's owner, whatever Bot runs work
  // there. A viewer of another User's billed Computer pays nothing for it, so
  // the viewer's own monthly amount never stands in for the owner's limit.
  const ownsBilledComputer = (): boolean =>
    billedComputer() && ports.session.computer()?.owner === ports.workspace.account().id;
  const ownsHostedComputer = (): boolean =>
    hostedComputer() && ports.session.computer()?.owner === ports.workspace.account().id;
  const viewerIsAdmin = (): boolean =>
    ports.workspace.account().role === "owner" || ports.workspace.account().role === "admin";
  // Compute has its own Deployment switch, independent of the Model pause. The
  // quota read refreshes every round while the capability read can still hold
  // the state from when the Computer was opened, so either may name the pause.
  const computePaused = (): boolean => {
    const current = quotaStatus() as
      | (QuotaStatusResult & { hosted_compute_paused?: boolean })
      | null;
    return (
      current?.hosted_compute_paused === true ||
      resolvedComputerCapability()?.compute_paused === true
    );
  };

  // The Space resolves the level a following Bot runs at. The composer's
  // Model value names it, so the reader sees the level without opening the
  // Bot panel. A failed read leaves the level out rather than guessing.
  const [spaceDefault, setSpaceDefault] = createSignal<{
    thinking: ThinkingLevel | null;
    preference: ThinkingLevel | null;
    allowPersonalProviders: boolean | null;
  }>({ thinking: null, preference: null, allowPersonalProviders: null });
  let thinkingRequest = 0;
  createEffect(
    () => ports.workspace.spaceSettings(),
    (settings) => {
      if (!settings) return;
      setSpaceDefault({
        thinking: settings.default_thinking ?? null,
        preference: settings.default_thinking_preference ?? null,
        allowPersonalProviders: settings.allow_personal_providers === true,
      });
    },
  );
  createEffect(
    () => ports.workspace.models()?.find((model) => model.is_default)?.id ?? "",
    (_defaultModelId, previousDefaultModelId) => {
      // When the shell already read `space_settings` during workspace boot,
      // adopt it on mount without issuing a duplicate RPC; only re-read when
      // the default Model changes afterwards.
      if (
        previousDefaultModelId === undefined &&
        untrack(() => ports.workspace.spaceSettings() != null)
      ) {
        return;
      }
      const request = ++thinkingRequest;
      // A new default Model makes the previous answer stale before the read
      // starts; leaving it in place would name the wrong level meanwhile.
      setSpaceDefault((current) => ({
        thinking: null,
        preference: null,
        allowPersonalProviders: current.allowPersonalProviders,
      }));
      if (typeof ports.workspace.commands?.command !== "function") return;
      void Promise.resolve(ports.workspace.commands.command("space_settings"))
        .then((answer) => {
          if (request === thinkingRequest) {
            setSpaceDefault({
              thinking: answer?.default_thinking ?? null,
              preference: answer?.default_thinking_preference ?? null,
              allowPersonalProviders: answer?.allow_personal_providers === true,
            });
          }
        })
        .catch(() => {
          if (request === thinkingRequest) {
            setSpaceDefault({
              thinking: null,
              preference: null,
              allowPersonalProviders: false,
            });
          }
        });
    },
  );
  onCleanup(() => {
    thinkingRequest += 1;
  });

  // The shell's live Space policy answers first after a SpaceUpdated event;
  // until it has one, this view's own policy read is the answer.
  const allowPersonalProviders = (): boolean | null => {
    const shared = ports.workspace.allowPersonalProviders();
    return shared !== undefined ? shared : spaceDefault().allowPersonalProviders;
  };
  const personalModelsAllowed = (): boolean => allowPersonalProviders() !== false;
  // The one reason worth naming for an unavailable Model: the Bot is pinned
  // to a Personal Model the Space turned off, so the reader can switch instead
  // of meeting a generic unavailable message.
  const personalModelDisabled = (): boolean => {
    const bot = ports.team.bot();
    const models = ports.workspace.models();
    return Boolean(bot && models && botPersonalModelDisabled(bot, models, personalModelsAllowed()));
  };

  const activeModel = createMemo(() => {
    const bot = ports.team.bot();
    const models = ports.workspace.models();
    if (!bot || !models || models.length === 0) return undefined;
    return resolvedBotModel(bot, models);
  });

  const activeModelScope = createMemo<ProviderScope | null>(() => {
    const resolved = activeModel();
    return resolved ? (resolved.scope ?? "space") : null;
  });

  const hasDeploymentModels = createMemo(() =>
    (ports.workspace.models() ?? []).some((model) => (model.scope ?? "space") === "deployment"),
  );

  const deploymentCreditGate = createMemo(() =>
    deploymentCreditGateOf(quotaStatus()?.deployment_credit),
  );

  const activeDeploymentModelBlocked = createMemo(() => {
    const active = activeModel();
    return active !== undefined && isDeploymentModelBlocked(active, deploymentCreditGate());
  });

  const modelReadiness = createMemo<BotModelReadiness>(() => {
    const group = ports.team.group();
    const bot = ports.team.bot();
    if (group || !bot || unavailable()) return "ready";
    // The Model list is still loading: the calm Chat stays and no onboarding
    // card flashes. Only the send gate below treats the Bot as not ready.
    const models = ports.workspace.models();
    if (models === undefined) return "ready";
    return botModelReadiness(
      bot,
      models,
      ports.workspace.providers() ?? [],
      personalModelsAllowed(),
      deploymentCreditGate(),
    );
  });
  const modelsLoaded = createMemo(() => ports.workspace.models() !== undefined);

  const privateOwnBot = () => {
    const bot = ports.team.bot();
    if (!bot || bot.owner !== ports.workspace.account().id || bot.access.kind !== "owner_only")
      return false;
    return !(ports.workspace.groups() ?? []).some((group) =>
      group.members.some((member) => member.member.kind === "bot" && member.member.id === bot.id),
    );
  };

  const canSwitchModel = createMemo(() => {
    const bot = ports.team.bot();
    const models = ports.workspace.models();
    const providers = ports.workspace.providers() ?? [];
    if (!bot || !models || bot.owner !== ports.workspace.account().id || !ports.session.onBotModel)
      return false;
    const allowPersonal = privateOwnBot() && personalModelsAllowed();
    const gate = deploymentCreditGate();
    return models.some(
      (model) =>
        model.tools &&
        modelUsable(model, providers) &&
        !isDeploymentModelBlocked(model, gate) &&
        (model.scope !== "personal" || allowPersonal),
    );
  });

  // The onboarding a loaded, empty one-to-one Chat shows in place of its
  // ordinary empty state. A template Bot's own starter prompts need no Model,
  // and a ready alternative Model leaves the composer's capsule as the one
  // action.
  const emptyOnboarding = createMemo(() => {
    if (!ports.session.conversationLoaded() || ports.team.group() != null || unavailable()) {
      return null;
    }
    const bot = ports.team.bot();
    if (!bot) return null;
    const readiness = modelReadiness();
    if (readiness === "ready") return null;
    if (readiness === "model_unavailable" && canSwitchModel()) return null;
    if (ports.session.draft() === "" && templateSuggestionsFrom(bot.starter_prompts) !== null) {
      return null;
    }
    return { bot, readiness };
  });

  const firstRunWelcome = () => !hasContent() && emptyOnboarding()?.readiness === "needs_setup";

  // The single authority for whether Deployment credit may speak to this
  // Conversation. Loading, failure, offline, an unresolved Bot/Model, or an
  // incomplete Group Bot list is `unknown` and therefore silent.
  const creditScope = createMemo<DeploymentCreditScope>(() => {
    const group = ports.team.group();
    if (group) {
      const ids = group.members
        .filter((entry) => entry.member.kind === "bot")
        .map((entry) => entry.member.id);
      return deploymentCreditScopeForGroup(ports.workspace.models(), ports.team.bots(), ids);
    }
    return deploymentCreditScopeForBot(ports.team.bot(), activeModel(), ports.workspace.models());
  });

  const creditClassification = createMemo(() =>
    classifyDeploymentCreditState({
      conversationReady:
        (ports.session.conversationLoadState?.() ??
          (ports.session.conversationLoaded() ? "ready" : "loading")) === "ready",
      connectionAvailable: connectionAvailable(),
      quotaKnown: quotaStatus() != null,
      credit: quotaStatus()?.deployment_credit,
      scope: creditScope(),
      billedOwnedComputer: ownsBilledComputer(),
      ownsHostedComputer: ownsHostedComputer(),
    }),
  );
  const quotaBanner = createMemo<{
    key: string;
    tone?: "info" | "warning";
    text: string;
    actionKind?: "switch_model" | "connect_provider" | "connect_personal";
    billingUrl?: string;
    supportUrl?: string;
    supportLabel?: string;
  } | null>(() => {
    if (firstRunWelcome()) return null;
    const current = quotaStatus();
    if (!current) return null;
    const classification = creditClassification();
    if (classification.state === "unknown") return null;
    const scope = activeModelScope();
    const hosted = hostedComputer();
    const billed = billedComputer();
    const owned = ownsBilledComputer();
    const ownsHosted = ownsHostedComputer();
    const billingUrl = ports.workspace.billingUrl() ?? undefined;
    const credit = current.deployment_credit;
    const creditActionKind = ():
      | "switch_model"
      | "connect_provider"
      | "connect_personal"
      | undefined =>
      creditActionKindFor({
        canSwitchModel: canSwitchModel(),
        canConnectProvider: viewerIsAdmin() && Boolean(ports.actions.onOpenModelsSettings),
        canConnectPersonal:
          !viewerIsAdmin() &&
          privateOwnBot() &&
          personalModelsAllowed() &&
          Boolean(ports.actions.onOpenPersonalModelsSettings),
      });
    // A paused Hosted Computer stops whatever Model the Bot runs, and the
    // Deployment's Compute switch reaches free Workers too, so the pause shows
    // without waiting for a rate.
    if (hosted && computePaused()) {
      const supportUrl = credit?.billing_support_url ?? undefined;
      return {
        key: "compute-paused",
        text: t("chat.quotaBanner.computePaused"),
        supportUrl,
        supportLabel: supportUrl ? t("credit.contactOperator") : undefined,
      };
    }
    // Personal Models bypass Space monthly quotas and Deployment credits. A
    // Hosted Computer still obeys Operator suspension and (when billed) its
    // owner's Account credit or Space monthly limit.
    if (scope === "personal" && !hosted) return null;
    const state = classification.state;
    if (state === "suspended") {
      const admin = viewerIsAdmin();
      const personal =
        personalModelsAllowed() && !canSwitchModel()
          ? ` ${t("chat.quotaBanner.personalModelHint")}`
          : "";
      const supportUrl = credit?.billing_support_url ?? undefined;
      return {
        key: "credit-suspended",
        text:
          t(
            admin
              ? "chat.quotaBanner.creditSuspendedAdmin"
              : "chat.quotaBanner.creditSuspendedMember",
          ) + personal,
        actionKind: creditActionKind(),
        billingUrl,
        supportUrl,
        supportLabel: supportUrl ? t("credit.contactOperator") : undefined,
      };
    }
    if (state === "paused") {
      const admin = viewerIsAdmin();
      const personal =
        personalModelsAllowed() && !canSwitchModel()
          ? ` ${t("chat.quotaBanner.personalModelHint")}`
          : "";
      const supportUrl = credit?.billing_support_url ?? undefined;
      return {
        key: "credit-paused",
        tone: "warning",
        text:
          t(admin ? "chat.quotaBanner.creditPausedAdmin" : "chat.quotaBanner.creditPausedMember") +
          personal,
        actionKind: creditActionKind(),
        billingUrl,
        supportUrl,
        supportLabel: supportUrl ? t("credit.contactOperator") : undefined,
      };
    }
    if (state === "exhausted") {
      if (classification.computeOnly) {
        return {
          key: "compute-credit-exhausted",
          text: t("chat.quotaBanner.computeExhausted"),
          billingUrl,
          supportUrl: credit?.billing_support_url ?? undefined,
        };
      }
      const admin = viewerIsAdmin();
      const parts = [
        t(
          admin
            ? "chat.quotaBanner.creditExhaustedAdmin"
            : "chat.quotaBanner.creditExhaustedMember",
        ),
      ];
      if (personalModelsAllowed() && !canSwitchModel()) {
        parts.push(t("chat.quotaBanner.personalModelHint"));
      }
      if (billed && owned) parts.push(t("chat.quotaBanner.computeFilesKept"));
      return {
        key: "credit-exhausted",
        tone: "warning",
        text: parts.join(" "),
        actionKind: creditActionKind(),
        billingUrl,
        supportUrl: credit?.billing_support_url ?? undefined,
      };
    }
    if (state === "unfunded") {
      const admin = viewerIsAdmin();
      const parts = [
        t(admin ? "chat.quotaBanner.creditUnfundedAdmin" : "chat.quotaBanner.creditUnfundedMember"),
      ];
      if (billed && owned) parts.push(t("chat.quotaBanner.computeFilesKept"));
      return {
        key: "credit-unfunded",
        text: parts.join(" "),
        actionKind: creditActionKind(),
        billingUrl,
        supportUrl: credit?.billing_support_url ?? undefined,
      };
    }
    // The viewer's own Space quota governs Space-shared Model spend (and
    // Hosted Compute on single-Space Hosted Deployments where no Deployment
    // credit exists). Deployment Models and multi-Space Hosted Compute draw
    // exclusively from Account Deployment credit and never from the Space
    // monthly limit.
    const memberRelevant = scope === "space" || (credit === undefined && owned);
    const member = memberRelevant ? current.member : null;
    if (member?.exhausted) {
      const files =
        credit === undefined && billed && owned ? ` ${t("chat.quotaBanner.computeFilesKept")}` : "";
      return {
        key: `member-exhausted:${member.month_key}`,
        text:
          t(
            viewerIsAdmin()
              ? "chat.quotaBanner.memberExhaustedAdmin"
              : "chat.quotaBanner.memberExhausted",
            {
              spent: formatMicroUsd(member.spent_micro_usd),
              limit: formatMicroUsd(member.limit_micro_usd ?? 0),
            },
          ) + files,
      };
    }
    // A Hosted Computer this viewer does not own still stops on its owner's
    // limit, Account credit, or Operator suspension. The banner stays generic
    // and never discloses another User's amounts.
    const computer = ports.session.computer();
    if (hosted && !ownsHosted && computer?.draining_reason) {
      const drain = quotaFailureOf(undefined, computer.draining_reason);
      if (drain === "compute_owner_limit") {
        return { key: "compute-owner-limit", text: t("chat.quotaBanner.computeOwnerLimit") };
      }
      if (drain === "compute_credit") {
        return { key: "compute-owner-credit", text: t("chat.quotaBanner.computeOwnerCredit") };
      }
      if (drain === "compute_suspended") {
        return {
          key: "compute-owner-suspended",
          text: t("chat.quotaBanner.computeOwnerSuspended"),
        };
      }
      if (drain === "compute_unavailable") {
        return { key: "compute-unavailable", text: t("chat.quotaBanner.computeUnavailable") };
      }
      if (drain === "compute_paused") {
        return { key: "compute-paused", text: t("chat.quotaBanner.computePaused") };
      }
    }
    if (state === "low") {
      return {
        key: "credit-low",
        text: t("chat.quotaBanner.creditLow", {
          remaining: formatCreditsRemaining(credit?.remaining_micro_usd ?? 0),
          granted: formatCredits(credit?.granted_micro_usd ?? 0),
        }),
        billingUrl,
        supportUrl: credit?.billing_support_url ?? undefined,
      };
    }
    if (member?.low_quota) {
      return {
        key: `member-low:${member.month_key}`,
        text: t(
          viewerIsAdmin() ? "chat.quotaBanner.memberLowAdmin" : "chat.quotaBanner.memberLow",
          {
            spent: formatMicroUsd(member.spent_micro_usd),
            limit: formatMicroUsd(member.limit_micro_usd ?? 0),
            month: member.month_key,
          },
        ),
      };
    }
    return null;
  });

  const visibleQuotaBanner = createMemo(() => {
    const banner = quotaBanner();
    if (!banner) return null;
    return isQuotaBannerDismissed(quotaAccountId(), quotaContext(), banner.key) ? null : banner;
  });

  // A Model is unavailable but another one this reader can write is ready:
  // the composer's capsule becomes the one action, and its send press opens
  // the chooser. The readiness itself stays model_unavailable, and sending
  // still travels through the blocked gate and the Space's own refusal.
  const hasModelChoice = createMemo(
    () => modelsLoaded() && modelReadiness() === "model_unavailable" && canSwitchModel(),
  );

  const modelBlockedPlaceholder = (): string | undefined => {
    const readiness = modelReadiness();
    const bot = ports.team.bot();
    if (readiness === "ready" || !bot) return undefined;
    if (hasModelChoice()) return undefined;
    return t(
      readiness === "needs_setup"
        ? "chat.placeholder.needsModel"
        : "chat.placeholder.modelUnavailable",
      { name: bot.name },
    );
  };

  // Brief non-persisted ready confirmation when a Bot transitions from needing
  // a Model to ready during the current visit, focusing the unlocked composer.
  const [justConnected, setJustConnected] = createSignal(false);
  let readinessConversation: string | null = null;
  let lastReadiness: BotModelReadiness = "ready";
  createEffect(
    () => [ports.session.conversationId(), modelReadiness()] as const,
    ([conversationId, current]) => {
      if (readinessConversation !== conversationId) {
        readinessConversation = conversationId;
        lastReadiness = current;
        setJustConnected(false);
        return;
      }
      const becameReady = lastReadiness !== "ready" && current === "ready";
      lastReadiness = current;
      if (becameReady) {
        setJustConnected(true);
        queueMicrotask(() => {
          if (!ports.chrome.retiring() && !document.querySelector('[role="dialog"], dialog')) {
            focusComposer();
          }
        });
      } else if (current !== "ready") {
        setJustConnected(false);
      }
    },
  );
  let messagesWhenConnected = 0;
  createEffect(
    () => [justConnected(), ports.session.messages().length] as const,
    ([connected, count]) => {
      if (!connected) {
        messagesWhenConnected = count;
        return;
      }
      if (count > messagesWhenConnected) setJustConnected(false);
    },
  );

  return {
    activeDeploymentModelBlocked,
    allowPersonalProviders,
    canSwitchModel,
    connectionAvailable,
    emptyOnboarding,
    firstRunWelcome,
    hasDeploymentModels,
    hasModelChoice,
    justConnected,
    modelBlockedPlaceholder,
    modelReadiness,
    modelsLoaded,
    personalModelDisabled,
    personalModelsAllowed,
    privateOwnBot,
    quotaStatus,
    sendBlockedOffline,
    setDismissedQuotaKey,
    spaceDefault,
    visibleQuotaBanner,
  };
}
