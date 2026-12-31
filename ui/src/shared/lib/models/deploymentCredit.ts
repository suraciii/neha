// One authority for whether Deployment credit, its pause, or its balance can
// speak to the open Chat. Every surface (the Chat banner, in-chat onboarding,
// the composer Model value, the chooser, and Settings → Models) classifies the
// same facts here instead of keeping its own copy of the order of checks.
import type { AccountCreditSummary, Bot, Model } from "@/shared/api";
import { isFreeDeploymentModel, resolvedBotModel } from "./modelPresentation/modelPresentation";

export type DeploymentCreditState =
  "unknown" | "suspended" | "paused" | "free_exempt" | "exhausted" | "unfunded" | "low" | "none";

// What the current Conversation resolves to, before any credit record is read.
export type DeploymentCreditScope =
  | { kind: "unknown" }
  | { kind: "paid_deployment" }
  | { kind: "free_deployment" }
  | { kind: "exempt" }
  | { kind: "group"; models: readonly Model[]; complete: boolean };

export interface DeploymentCreditInput {
  /** The Conversation's first read is ready (not loading or failed). */
  conversationReady: boolean;
  /** The browser is online and the command connection is up. */
  connectionAvailable: boolean;
  /** Whether the quota read answered; false hides every credit state. */
  quotaKnown?: boolean;
  credit: AccountCreditSummary | null | undefined;
  scope: DeploymentCreditScope;
  /** The viewer owns a billed Hosted Computer on this Conversation. */
  billedOwnedComputer?: boolean;
  /** The viewer owns any Hosted Computer on this Conversation (for suspension). */
  ownsHostedComputer?: boolean;
}

export interface DeploymentCreditClassification {
  state: DeploymentCreditState;
  /** Whether Deployment credit can affect the current selection or Computer. */
  relevant: boolean;
  /** True when the notice is about an owned billed Hosted Computer rather than the Model. */
  computeOnly: boolean;
  /** Known free-deployment answer; null while the selection is unknown. */
  activeIsFreeDeployment: boolean | null;
  paidDeploymentModel: boolean;
  groupDeploymentRelevant: boolean;
}

export function deploymentCreditScopeForModel(
  model: Model | null | undefined,
): DeploymentCreditScope {
  if (!model) return { kind: "unknown" };
  const scope = model.scope ?? "space";
  if (scope !== "deployment") return { kind: "exempt" };
  return isFreeDeploymentModel(model) ? { kind: "free_deployment" } : { kind: "paid_deployment" };
}

export function deploymentCreditScopeForBot(
  activeBot: Bot | null | undefined,
  activeModel: Model | undefined,
  models: readonly Model[] | undefined,
): DeploymentCreditScope {
  if (!activeBot || models === undefined) return { kind: "unknown" };
  if (activeModel !== undefined) return deploymentCreditScopeForModel(activeModel);
  // A Bot that follows the Space default can lose the resolved Model when the
  // Space removes `is_default` (a global pause, suspension, or exhausted
  // Deployment credit). The Conversation is still ready and the Bot still
  // follows Deployment Models, so classify the Deployment Models that remain
  // instead of treating it as an unresolved selection.
  if (activeBot.model !== null) return { kind: "unknown" };
  const deploymentModels = models.filter((known) => (known.scope ?? "space") === "deployment");
  if (deploymentModels.length === 0) return { kind: "exempt" };
  return deploymentModels.every(isFreeDeploymentModel)
    ? { kind: "free_deployment" }
    : { kind: "paid_deployment" };
}

export function deploymentCreditScopeForGroup(
  models: readonly Model[] | undefined,
  bots: readonly Bot[] | undefined,
  groupBotIds: readonly string[],
): DeploymentCreditScope {
  if (models === undefined) return { kind: "unknown" };
  if (groupBotIds.length === 0) {
    const spaceDefault = models.find(
      (known) => known.is_default && (known.scope ?? "space") !== "personal",
    );
    if (!spaceDefault) return { kind: "unknown" };
    return deploymentCreditScopeForModel(spaceDefault);
  }
  // A Group whose Bot list has not arrived, or is missing a member, cannot
  // say which Models it uses: stay silent instead of guessing.
  if (bots === undefined) return { kind: "unknown" };
  const byId = new Map(bots.map((bot) => [bot.id, bot]));
  const resolved: Model[] = [];
  for (const id of groupBotIds) {
    const bot = byId.get(id);
    if (!bot) return { kind: "unknown" };
    const model = resolvedBotModel(bot, models);
    if (!model) return { kind: "unknown" };
    resolved.push(model);
  }
  return { kind: "group", models: resolved, complete: true };
}

export function classifyDeploymentCreditState(
  input: DeploymentCreditInput,
): DeploymentCreditClassification {
  const {
    conversationReady,
    connectionAvailable,
    quotaKnown = true,
    credit,
    scope,
    billedOwnedComputer = false,
    ownsHostedComputer = false,
  } = input;
  const unknown = (): DeploymentCreditClassification => ({
    state: "unknown",
    relevant: false,
    computeOnly: false,
    activeIsFreeDeployment: null,
    paidDeploymentModel: false,
    groupDeploymentRelevant: false,
  });
  if (!conversationReady || !connectionAvailable || !quotaKnown) return unknown();
  if (scope.kind === "unknown") return unknown();
  if (scope.kind === "group" && !scope.complete) return unknown();

  const groupDeploymentModels =
    scope.kind === "group"
      ? scope.models.filter((model) => (model.scope ?? "space") === "deployment")
      : [];
  const groupDeploymentRelevant = scope.kind === "group" && groupDeploymentModels.length > 0;
  const freeDeployment =
    scope.kind === "free_deployment" ||
    (scope.kind === "group" &&
      groupDeploymentModels.length > 0 &&
      groupDeploymentModels.every(isFreeDeploymentModel));
  const paidDeploymentModel =
    scope.kind === "paid_deployment" ||
    (scope.kind === "group" &&
      groupDeploymentModels.some((model) => !isFreeDeploymentModel(model)));
  const deploymentRelevant =
    scope.kind === "paid_deployment" || scope.kind === "free_deployment" || groupDeploymentRelevant;
  const activeIsFreeDeployment =
    scope.kind === "group"
      ? groupDeploymentModels.length > 0 && groupDeploymentModels.every(isFreeDeploymentModel)
      : freeDeployment;
  const base = {
    relevant: deploymentRelevant || billedOwnedComputer,
    activeIsFreeDeployment,
    paidDeploymentModel,
    groupDeploymentRelevant,
  };
  if (!credit) return { ...base, state: "none", computeOnly: false };

  if (credit.suspended && (deploymentRelevant || billedOwnedComputer || ownsHostedComputer)) {
    return { ...base, state: "suspended", computeOnly: false };
  }
  // A global pause folds into the server's `exhausted` flag, so it must be
  // classified before any spent-balance branch.
  if (credit.global_paused && deploymentRelevant) {
    return { ...base, state: "paused", computeOnly: false };
  }
  if (!deploymentRelevant && !billedOwnedComputer) {
    return { ...base, state: "free_exempt", computeOnly: false };
  }
  if (freeDeployment && !billedOwnedComputer) {
    return { ...base, state: "free_exempt", computeOnly: false };
  }

  // A Model-only pause also folds into `exhausted`; count the balance as spent
  // only when it is actually gone (or the pause was handled above).
  const spent = credit.exhausted && (!credit.global_paused || credit.remaining_micro_usd === 0);
  if (spent) {
    if (paidDeploymentModel) {
      return {
        ...base,
        state: credit.granted_micro_usd === 0 ? "unfunded" : "exhausted",
        computeOnly: false,
      };
    }
    if (billedOwnedComputer) {
      return { ...base, state: "exhausted", computeOnly: freeDeployment };
    }
    return { ...base, state: "free_exempt", computeOnly: false };
  }
  if (credit.low_credit && (deploymentRelevant || billedOwnedComputer)) {
    return { ...base, state: "low", computeOnly: false };
  }
  return { ...base, state: "none", computeOnly: false };
}

export type CreditActionKind = "switch_model" | "connect_provider" | "connect_personal";

export interface CreditActionOptions {
  canSwitchModel: boolean;
  canConnectProvider: boolean;
  canConnectPersonal: boolean;
}

// The actionable next step a credit banner may offer: switch to another Model
// this reader can use, connect a Provider (Admin), or connect a Personal
// Provider (Member with a private Bot).
export function creditActionKind(options: CreditActionOptions): CreditActionKind | undefined {
  if (options.canSwitchModel) return "switch_model";
  if (options.canConnectProvider) return "connect_provider";
  if (options.canConnectPersonal) return "connect_personal";
  return undefined;
}
