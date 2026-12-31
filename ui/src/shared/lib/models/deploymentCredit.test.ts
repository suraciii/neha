import { describe, expect, it } from "vitest";
import type { AccountCreditSummary, Bot, Model } from "@/shared/api";
import {
  classifyDeploymentCreditState,
  creditActionKind,
  deploymentCreditScopeForBot,
  deploymentCreditScopeForGroup,
  deploymentCreditScopeForModel,
} from "./deploymentCredit";

function model(id: string, scope: Model["scope"], free = false): Model {
  return {
    id,
    name: id,
    provider: "p1",
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: false,
    tools: true,
    thinking: null,
    thinking_levels: [],
    is_default: false,
    scope,
    ...(scope === "deployment" ? { pricing: { input: free ? 0 : 1, output: free ? 0 : 1 } } : {}),
  } as Model;
}

function bot(id: string, modelId: string | null): Bot {
  return {
    id,
    owner: "u1",
    name: id,
    model: modelId,
  } as Bot;
}

function credit(overrides: Partial<AccountCreditSummary> = {}): AccountCreditSummary {
  return {
    granted_micro_usd: 10_000_000,
    spent_micro_usd: 0,
    compute_spent_micro_usd: 0,
    model_spent_micro_usd: 0,
    remaining_micro_usd: 10_000_000,
    suspended: false,
    global_paused: false,
    low_credit: false,
    exhausted: false,
    ...overrides,
  };
}

const paid = { kind: "paid_deployment" as const };
const free = { kind: "free_deployment" as const };
const exempt = { kind: "exempt" as const };
const unknown = { kind: "unknown" as const };

function classify(
  scope: Parameters<typeof classifyDeploymentCreditState>[0]["scope"],
  overrides: Partial<Parameters<typeof classifyDeploymentCreditState>[0]> = {},
) {
  return classifyDeploymentCreditState({
    conversationReady: true,
    connectionAvailable: true,
    quotaKnown: true,
    credit: credit(),
    scope,
    ...overrides,
  });
}

describe("the Deployment credit classifier", () => {
  it("is unknown and silent while the conversation, connection, or model is unresolved", () => {
    for (const overrides of [
      { conversationReady: false },
      { connectionAvailable: false },
      { quotaKnown: false },
    ]) {
      const result = classify(paid, overrides);
      expect(result.state).toBe("unknown");
      expect(result.activeIsFreeDeployment).toBeNull();
    }
    expect(classify(unknown).state).toBe("unknown");
    expect(classify(unknown).activeIsFreeDeployment).toBeNull();
    expect(
      classify({ kind: "group", models: [model("m", "deployment")], complete: false }).state,
    ).toBe("unknown");
    expect(deploymentCreditScopeForBot(null, model("m", "space"), [model("m", "space")]).kind).toBe(
      "unknown",
    );
    expect(deploymentCreditScopeForBot(bot("b", "m"), undefined, []).kind).toBe("unknown");
    expect(deploymentCreditScopeForBot(bot("b", "m"), model("m", "space"), undefined).kind).toBe(
      "unknown",
    );
    // A fixed Bot pointing at a missing Model stays unresolved.
    expect(
      deploymentCreditScopeForBot(bot("b", "missing"), undefined, [model("m", "deployment")]).kind,
    ).toBe("unknown");
  });

  it("classifies a default-following Bot by the Deployment Models that remain", () => {
    expect(
      deploymentCreditScopeForBot(bot("b", null), undefined, [model("p", "personal")]),
    ).toEqual(exempt);
    expect(
      deploymentCreditScopeForBot(bot("b", null), undefined, [model("f", "deployment", true)]),
    ).toEqual({ kind: "free_deployment" });
    expect(
      deploymentCreditScopeForBot(bot("b", null), undefined, [
        model("f", "deployment", true),
        model("d", "deployment"),
      ]),
    ).toEqual({ kind: "paid_deployment" });
    expect(deploymentCreditScopeForBot(bot("b", null), undefined, [model("m", "space")])).toEqual(
      exempt,
    );
  });

  it("classifies suspended before paused, free exemption, and spent credit", () => {
    const result = classify(paid, {
      credit: credit({
        suspended: true,
        global_paused: true,
        exhausted: true,
        granted_micro_usd: 0,
        remaining_micro_usd: 0,
      }),
    });
    expect(result.state).toBe("suspended");
    expect(result.relevant).toBe(true);
    expect(classify(exempt, { credit: credit({ suspended: true }) }).state).toBe("free_exempt");
    expect(
      classify(exempt, {
        credit: credit({ suspended: true }),
        ownsHostedComputer: true,
      }).state,
    ).toBe("suspended");
  });

  it("classifies global_paused before exhausted and unfunded even on the zero paused fallback", () => {
    const result = classify(paid, {
      credit: credit({
        global_paused: true,
        exhausted: true,
        granted_micro_usd: 0,
        remaining_micro_usd: 0,
      }),
    });
    expect(result.state).toBe("paused");
    // A managed-Model pause does not blame a non-deployment Model's Space.
    expect(
      classify(exempt, {
        credit: credit({
          global_paused: true,
          exhausted: true,
          remaining_micro_usd: 9_000_000,
        }),
      }).state,
    ).toBe("free_exempt");
  });

  it("exempts free deployment, personal, and space models from spent credit", () => {
    const zero = credit({ granted_micro_usd: 0, remaining_micro_usd: 0, exhausted: true });
    expect(classify(free, { credit: zero }).state).toBe("free_exempt");
    expect(classify(exempt, { credit: zero }).state).toBe("free_exempt");
    expect(classify(free).activeIsFreeDeployment).toBe(true);
    expect(classify(paid).activeIsFreeDeployment).toBe(false);
    expect(classify(free).state).toBe("free_exempt");
  });

  it("reports exhausted and unfunded only for a confirmed paid deployment model", () => {
    expect(
      classify(paid, { credit: credit({ exhausted: true, remaining_micro_usd: 0 }) }).state,
    ).toBe("exhausted");
    const unfunded = classify(paid, {
      credit: credit({ granted_micro_usd: 0, remaining_micro_usd: 0, exhausted: true }),
    });
    expect(unfunded.state).toBe("unfunded");
    // A non-deployment Model on an owned billed Computer is not "unfunded".
    expect(
      classify(exempt, {
        credit: credit({ granted_micro_usd: 0, remaining_micro_usd: 0, exhausted: true }),
        billedOwnedComputer: true,
      }).state,
    ).toBe("exhausted");
  });

  it("marks a free deployment model on an owned billed Computer as compute-only exhausted", () => {
    const result = classify(free, {
      credit: credit({ exhausted: true, remaining_micro_usd: 0 }),
      billedOwnedComputer: true,
    });
    expect(result.state).toBe("exhausted");
    expect(result.computeOnly).toBe(true);
  });

  it("reports low balance only while credit is relevant and not exempt", () => {
    const low = credit({ low_credit: true, remaining_micro_usd: 1_000_000 });
    expect(classify(paid, { credit: low }).state).toBe("low");
    expect(classify(free, { credit: low }).state).toBe("free_exempt");
    expect(classify(free, { credit: low, billedOwnedComputer: true }).state).toBe("low");
    expect(classify(exempt, { credit: low }).state).toBe("free_exempt");
  });

  it("stays silent when no deployment credit record exists", () => {
    expect(classify(paid, { credit: undefined }).state).toBe("none");
    expect(classify(paid, { credit: null }).state).toBe("none");
  });

  it("resolves Group scopes from complete Bot membership and rejects an incomplete list", () => {
    const freeDep = model("free", "deployment", true);
    const paidDep = model("paid", "deployment");
    const space = model("space", "space");
    const bots = [bot("b1", null), bot("b2", null)];
    const models = [{ ...freeDep, is_default: true }, paidDep, space];
    expect(deploymentCreditScopeForGroup(models, bots, ["b1", "b2"]).kind).toBe("group");
    expect(deploymentCreditScopeForGroup(models, undefined, ["b1"]).kind).toBe("unknown");
    expect(deploymentCreditScopeForGroup(models, [bots[0]!], ["b1", "b2"]).kind).toBe("unknown");
    expect(
      deploymentCreditScopeForGroup([{ ...paidDep, is_default: true }], undefined, []).kind,
    ).toBe("paid_deployment");
    const groupFree = deploymentCreditScopeForGroup(
      [{ ...freeDep, is_default: true }],
      [bot("b1", null)],
      ["b1"],
    );
    expect(classify(groupFree).state).toBe("free_exempt");
    const groupPaid = deploymentCreditScopeForGroup(
      [{ ...paidDep, is_default: true }],
      [bot("b1", null)],
      ["b1"],
    );
    expect(
      classify(groupPaid, {
        credit: credit({ granted_micro_usd: 0, remaining_micro_usd: 0, exhausted: true }),
      }).state,
    ).toBe("unfunded");
  });

  it("maps models to paid, free, and exempt scopes", () => {
    expect(deploymentCreditScopeForModel(model("p", "deployment"))).toEqual(paid);
    expect(deploymentCreditScopeForModel(model("f", "deployment", true))).toEqual(free);
    expect(deploymentCreditScopeForModel(model("s", "space"))).toEqual(exempt);
    expect(deploymentCreditScopeForModel(model("u", "personal"))).toEqual(exempt);
    expect(deploymentCreditScopeForModel(undefined)).toEqual(unknown);
  });
});

describe("creditActionKind", () => {
  it("offers the most specific executable action", () => {
    expect(
      creditActionKind({
        canSwitchModel: true,
        canConnectProvider: true,
        canConnectPersonal: true,
      }),
    ).toBe("switch_model");
    expect(
      creditActionKind({
        canSwitchModel: false,
        canConnectProvider: true,
        canConnectPersonal: true,
      }),
    ).toBe("connect_provider");
    expect(
      creditActionKind({
        canSwitchModel: false,
        canConnectProvider: false,
        canConnectPersonal: true,
      }),
    ).toBe("connect_personal");
    expect(
      creditActionKind({
        canSwitchModel: false,
        canConnectProvider: false,
        canConnectPersonal: false,
      }),
    ).toBeUndefined();
  });
});
