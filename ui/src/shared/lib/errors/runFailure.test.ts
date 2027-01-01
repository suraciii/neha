import { describe, expect, it } from "vitest";
import type { RunActivity } from "@/shared/api";
import {
  budgetFailureCopy,
  budgetFailureOf,
  failureCodeOf,
  failureKey,
  failureLooksLikeLostComputer,
  failureLooksLikeModel,
  failureLooksLikeOfflineComputer,
  failureLooksLikeQueueExhausted,
  failureLooksLikeWakeTimeout,
  isRestartRecoveredError,
  isTransientRunFailure,
  localizedFailureCopy,
  offlineFailureBelongsToComputer,
  quotaFailureKey,
  quotaFailureOf,
  quotaFailureOffersSupport,
  quotaSupportLabelKey,
} from "./runFailure";

function run(error: string | null, actions: RunActivity["actions"] = []): RunActivity {
  return {
    run: "r1",
    bot: "b1",
    step: 1,
    actions,
    plan: [],
    files: [],
    error,
    usage: null,
  };
}

describe("failureLooksLikeModel", () => {
  it("matches Model, Provider, credential, and URL failures", () => {
    for (const failure of [
      "the Provider rejected the credential (HTTP 401): invalid API key",
      "the Model returned an empty reply",
      "the request is larger than the Model's context",
      "check the base URL — did you mean https://api.example.com/v1?",
      "unauthorized",
    ]) {
      expect(failureLooksLikeModel(failure), failure).toBe(true);
    }
  });

  it("leaves a tool or run-control failure to its own explanation", () => {
    for (const failure of [
      null,
      undefined,
      "",
      "the shell exited with code 1",
      "the Run was stopped by its owner",
      "the workspace path is not allowed",
    ]) {
      expect(failureLooksLikeModel(failure), String(failure)).toBe(false);
    }
  });
});

describe("isRestartRecoveredError", () => {
  it("matches only the two fixed Space restart markers", () => {
    expect(isRestartRecoveredError("[Service restarted — read-only action did not return]")).toBe(
      true,
    );
    expect(isRestartRecoveredError("[Service restarted — action result unknown]")).toBe(true);
    expect(
      isRestartRecoveredError(
        "[Service restarted — action result unknown]\nThe Space restarted while this action was in flight.",
      ),
    ).toBe(true);
    expect(isRestartRecoveredError("the Computer went offline")).toBe(false);
    expect(isRestartRecoveredError("")).toBe(false);
    expect(isRestartRecoveredError(null)).toBe(false);
    expect(isRestartRecoveredError(undefined)).toBe(false);
  });
});

describe("failureLooksLikeQueueExhausted", () => {
  it("matches only the fixed queue-exhausted failure sentence", () => {
    expect(
      failureLooksLikeQueueExhausted("the Hosted Computer is busy and could not start right now"),
    ).toBe(true);
    // Older records may keep the wrapped failure prefix.
    expect(
      failureLooksLikeQueueExhausted(
        "I could not answer: the Hosted Computer is busy and could not start right now",
      ),
    ).toBe(true);
    expect(failureLooksLikeQueueExhausted("the Hosted Computer is busy")).toBe(false);
    expect(failureLooksLikeQueueExhausted("the shell exited with code 1")).toBe(false);
    expect(failureLooksLikeQueueExhausted(null)).toBe(false);
    expect(failureLooksLikeQueueExhausted(undefined)).toBe(false);
  });
});

describe("failureLooksLikeWakeTimeout and failureLooksLikeLostComputer", () => {
  it("matches only the fixed wake-timeout and lost-computer sentences", () => {
    expect(failureLooksLikeWakeTimeout("the Computer did not come online in time")).toBe(true);
    expect(
      failureLooksLikeWakeTimeout("I could not answer: the Computer did not come online in time"),
    ).toBe(true);
    expect(failureLooksLikeWakeTimeout("timed out")).toBe(false);
    expect(failureLooksLikeWakeTimeout(null)).toBe(false);

    expect(failureLooksLikeLostComputer("I lost my Computer before the action returned.")).toBe(
      true,
    );
    expect(
      failureLooksLikeLostComputer(
        "I could not answer: I lost my Computer before the action returned.",
      ),
    ).toBe(true);
    expect(failureLooksLikeLostComputer("the Computer went offline")).toBe(false);
    expect(failureLooksLikeLostComputer(undefined)).toBe(false);
  });
});

describe("failureCodeOf", () => {
  it("prefers the record's stable code", () => {
    expect(failureCodeOf("auth_failed", "anything")).toBe("auth_failed");
    expect(failureCodeOf("truncated", null)).toBe("truncated");
  });

  it("recognizes the English failure text of an older record", () => {
    expect(
      failureCodeOf(null, "I could not answer: the Provider cut the reply at its output limit"),
    ).toBe("truncated");
    expect(
      failureCodeOf(undefined, "the Provider closed the stream before the reply was complete"),
    ).toBe("stream_ended");
    expect(failureCodeOf(null, "The Model returned an empty reply.")).toBe("empty_reply");
    expect(
      failureCodeOf(null, "the Provider rejected the credential (HTTP 401): invalid API key"),
    ).toBe("auth_failed");
    expect(failureCodeOf("future_code", "the Provider filtered the reply")).toBe("filtered");
    expect(
      failureCodeOf(
        null,
        "I could not answer: the Provider rate-limited the call (HTTP 429): slow down",
      ),
    ).toBe("rate_limited");
    expect(
      failureCodeOf(
        null,
        "I could not answer: the Provider could not be reached (dns): host not found",
      ),
    ).toBe("provider_unavailable");
    expect(
      failureCodeOf(
        null,
        "I stopped this run at its next safe point because it reached its Action limit: actions used: 3 (limit: 3).",
      ),
    ).toBe("budget_exceeded");
    expect(
      failureCodeOf(
        null,
        "I stopped this run at its next safe point because it reached its wall-clock limit: 12.500s elapsed (limit: 30.000s).",
      ),
    ).toBe("budget_exceeded");
    expect(
      failureCodeOf(
        null,
        "I could not answer: the monthly Space Model spending limit was reached (resets 2026-12-01); ask a Space Admin to adjust the limit or switch a private Bot to a Personal Model",
      ),
    ).toBe("quota_exceeded");
    expect(
      failureCodeOf(
        null,
        "I could not answer: your monthly Space Model spending limit is reached ($1.00 / $2.00, resets 2026-12-01); ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model",
      ),
    ).toBe("quota_exceeded");
    expect(
      failureCodeOf(
        null,
        'I could not answer: this Space enforces monthly spending limits, and Model "m1" has no configured price; ask a Space Admin to set its price or mark it Free ($0) in Settings -> Models',
      ),
    ).toBe("quota_exceeded");
  });

  it("leaves a tool, stop, or unknown English failure alone", () => {
    expect(failureCodeOf(null, "the shell exited with code 1")).toBeNull();
    expect(failureCodeOf(null, "the provider rejected the model request")).toBeNull();
    expect(failureCodeOf(null, "I could not answer: the shell is not reachable")).toBeNull();
    expect(failureCodeOf(null, null)).toBeNull();
    expect(failureCodeOf(null, "")).toBeNull();
  });

  it("leaves a successful message that quotes a failure phrase alone", () => {
    // The old loose marker match rewrote ordinary replies that only quoted a
    // phrase. An anchored sentence match keeps the whole reply as written.
    expect(
      failureCodeOf(
        null,
        'When the Model has nothing to say it replies "The Model returned an empty reply."',
      ),
    ).toBeNull();
    expect(
      failureCodeOf(
        null,
        'A Model with "has no configured price" cannot be billed for a Space limit.',
      ),
    ).toBeNull();
    expect(
      failureCodeOf(
        null,
        'The guide quotes: "the Provider rate-limited the call (HTTP 429): slow down" as an example.',
      ),
    ).toBeNull();
    expect(
      failureCodeOf(null, "Earlier I saw: has no configured price in the settings page."),
    ).toBeNull();
  });
});

describe("localizedFailureCopy", () => {
  it("maps every recognizable failure class to one copy key and its params", () => {
    expect(
      localizedFailureCopy(
        "I could not answer: the Provider cut the reply at its output limit",
        undefined,
        "zh-CN",
      ),
    ).toEqual({ key: "chat.failure.truncated" });
    expect(localizedFailureCopy("The Model returned an empty reply.", undefined, "zh-CN")).toEqual({
      key: "chat.failure.empty_reply",
    });
    expect(
      localizedFailureCopy(
        "the Provider closed the stream before the reply was complete",
        undefined,
        "zh-CN",
      ),
    ).toEqual({ key: "chat.failure.stream_ended" });
    expect(
      localizedFailureCopy(
        "I could not answer: the Provider failed (HTTP 502): error code: 502",
        undefined,
        "zh-CN",
      ),
    ).toEqual({ key: "chat.failure.provider_unavailable" });
    expect(
      localizedFailureCopy(
        "I could not answer: the Provider rate-limited the call (HTTP 429): slow down",
        undefined,
        "zh-CN",
      ),
    ).toEqual({ key: "chat.failure.rate_limited" });
    expect(
      localizedFailureCopy(
        "I could not continue after the interruption: step 35's shell action never returned and cannot be verified.",
        undefined,
        "zh-CN",
      ),
    ).toEqual({ key: "chat.failure.interrupted" });
    expect(localizedFailureCopy("anything", "truncated", "zh-CN")).toEqual({
      key: "chat.failure.truncated",
    });

    expect(
      localizedFailureCopy(
        "the Hosted Computer is busy and could not start right now",
        undefined,
        "zh-CN",
      ),
    ).toEqual({ key: "chat.activity.queueExhausted" });
    expect(
      localizedFailureCopy(
        "I could not answer: the Hosted Computer is busy and could not start right now",
        undefined,
        "zh-CN",
      ),
    ).toEqual({ key: "chat.activity.queueExhausted" });
    expect(
      localizedFailureCopy("the Computer did not come online in time", undefined, "zh-CN"),
    ).toEqual({ key: "chat.activity.wakeTimeout" });
    expect(
      localizedFailureCopy("I lost my Computer before the action returned.", undefined, "zh-CN"),
    ).toEqual({ key: "chat.activity.lostComputer" });

    const credit =
      "I could not answer: this Space's Deployment hosted Model credit is exhausted ($1.00 / $2.00); ask your Deployment Operator for more credit or switch to a Space or Personal Model";
    expect(localizedFailureCopy(credit, undefined, "zh-CN")).toEqual({
      key: "chat.failure.quota.deployment_credit_member",
    });
    expect(localizedFailureCopy(credit, undefined, "zh-CN", true)).toEqual({
      key: "chat.failure.quota.deployment_credit_admin",
    });
    // Fixed Computer sentences outrank a coded failure, and quota details
    // outrank the generic code; surrounding whitespace never changes either.
    expect(
      localizedFailureCopy(
        "  I could not answer: the Hosted Computer is busy and could not start right now  ",
        "truncated",
        "zh-CN",
      ),
    ).toEqual({ key: "chat.activity.queueExhausted" });
    expect(
      localizedFailureCopy(
        "  the Computer did not come online in time  ",
        "provider_unavailable",
        "zh-CN",
      ),
    ).toEqual({ key: "chat.activity.wakeTimeout" });
    expect(localizedFailureCopy(`  ${credit}  `, "quota_exceeded", "zh-CN", true)).toEqual({
      key: "chat.failure.quota.deployment_credit_admin",
    });

    const wallClock =
      "I stopped this run at its next safe point because it reached its wall-clock limit: 3731.533s elapsed (limit: 3600s).";
    expect(localizedFailureCopy(wallClock, undefined, "zh-CN")).toEqual({
      key: "chat.failure.budget_exceeded.wall_clock",
      params: { limit: "1 小时" },
    });
    expect(localizedFailureCopy(`  ${wallClock}  `, "budget_exceeded", "zh-CN")).toEqual({
      key: "chat.failure.budget_exceeded.wall_clock",
      params: { limit: "1 小时" },
    });
    const actions =
      "I stopped this run at its next safe point because it reached its Action limit: actions used: 200 (limit: 200).";
    expect(localizedFailureCopy(actions, undefined, "en-US")).toEqual({
      key: "chat.failure.budget_exceeded.actions",
      params: { limit: 200 },
    });
  });

  it("returns null for ordinary prose that only mentions a failure phrase", () => {
    for (const text of [
      'The log said "The Model returned an empty reply." and "has no configured price" as examples.',
      "Here is the kept prose; it mentions the Provider cut the reply at its output limit.",
      "I could not answer: the shell is not reachable",
      "Earlier I saw: has no configured price in the settings page.",
      "The note said the Hosted Computer is busy and could not start right now.",
      "I lost my Computer before the action returned. Then I bought a new one.",
      "",
      null,
      undefined,
    ]) {
      expect(localizedFailureCopy(text, undefined, "zh-CN"), String(text)).toBeNull();
    }
  });
});

describe("interrupted failure", () => {
  it("recognizes the stable code and all three legacy sentences", () => {
    expect(failureCodeOf("interrupted", "anything")).toBe("interrupted");
    expect(isTransientRunFailure("interrupted")).toBe(true);
    for (const sentence of [
      "I could not continue after the interruption: step 35's shell action never returned and cannot be verified.",
      "I could not continue after the interruption: another action's result is unknown.",
      "the Space stopped before the run finished: step 35's shell action never returned and cannot be verified",
      "I stopped while an action was running. Its result is unknown: its recorded arguments cannot be read: bad json. I did not run it again.",
    ]) {
      expect(failureCodeOf(null, sentence), sentence).toBe("interrupted");
      expect(failureCodeOf(undefined, sentence), sentence).toBe("interrupted");
    }
  });

  it("does not rewrite ordinary prose that mentions the phrases", () => {
    for (const text of [
      "I could not continue after the interruption: ",
      "the Space stopped before the run finished: ",
      "I stopped while an action was running. Its result is unknown: detail.",
      "I stopped while an action was running. Its result is unknown:  I did not run it again.",
      "Earlier I saw: I could not continue after the interruption: something",
      "The Space stopped before the run finished: something",
    ]) {
      expect(failureCodeOf(null, text), text).toBeNull();
    }
  });

  it("distinguishes repeated restarts and stale outages from the generic interruption copy", () => {
    const repeated =
      "the Space stopped before the run finished: the service restarted several times in a row";
    const stale = "the Space stopped before the run finished: the service was offline for a while";
    const repeatedBubble =
      "I could not continue after the interruption: the service restarted several times in a row.";
    const staleBubble =
      "I could not continue after the interruption: the service was offline for a while.";
    expect(localizedFailureCopy(repeated, "interrupted", "zh-CN")).toEqual({
      key: "chat.failure.interrupted.repeated",
    });
    expect(localizedFailureCopy(stale, undefined, "zh-CN")).toEqual({
      key: "chat.failure.interrupted.stale",
    });
    expect(localizedFailureCopy(`  ${repeated}  `, undefined, "en-US")).toEqual({
      key: "chat.failure.interrupted.repeated",
    });
    expect(localizedFailureCopy(repeatedBubble, undefined, "zh-CN")).toEqual({
      key: "chat.failure.interrupted.repeated",
    });
    expect(localizedFailureCopy(staleBubble, undefined, "en-US")).toEqual({
      key: "chat.failure.interrupted.stale",
    });
    // Only the copy narrows: the stable code and transient class stay unchanged.
    expect(failureCodeOf("interrupted", repeated)).toBe("interrupted");
    expect(failureKey("interrupted")).toBe("chat.failure.interrupted");
    expect(isTransientRunFailure("interrupted")).toBe(true);

    // Other interrupted reasons and non-whole sentences keep the generic copy.
    expect(
      localizedFailureCopy(
        "the Space stopped before the run finished: step 35's shell action never returned and cannot be verified",
        "interrupted",
        "zh-CN",
      ),
    ).toEqual({ key: "chat.failure.interrupted" });
    expect(
      localizedFailureCopy(
        "the Space stopped before the run finished: the service was offline for a while and then more",
        "interrupted",
        "zh-CN",
      ),
    ).toEqual({ key: "chat.failure.interrupted" });
    expect(
      localizedFailureCopy(
        'The log said "the Space stopped before the run finished: the service restarted several times in a row" as an example.',
        undefined,
        "zh-CN",
      ),
    ).toBeNull();
    for (const text of [
      "I could not continue after the interruption: the service restarted several times in a row",
      "I could not continue after the interruption: the service restarted several times in a row. And more.",
      "I could not continue after the interruption: the service was offline for a while",
      "Earlier I could not continue after the interruption: the service restarted several times in a row.",
    ]) {
      expect(localizedFailureCopy(text, "interrupted", "zh-CN"), text).toEqual({
        key: "chat.failure.interrupted",
      });
    }
  });
});

describe("failureLooksLikeOfflineComputer", () => {
  it("matches the Space refusing a Computer that is offline", () => {
    for (const failure of [
      "This computer is offline, so nothing can run there now",
      "the source Computer is offline, so nothing can be read there now",
    ]) {
      expect(failureLooksLikeOfflineComputer(failure), failure).toBe(true);
    }
  });

  it("leaves another failure to its own explanation", () => {
    for (const failure of [
      null,
      undefined,
      "",
      "the shell exited with code 1",
      "the Provider rejected the credential (HTTP 401)",
    ]) {
      expect(failureLooksLikeOfflineComputer(failure), String(failure)).toBe(false);
    }
  });
});

describe("quotaFailureOf", () => {
  const ownerLimit =
    "I could not answer: your monthly Space Model spending limit is reached ($1.00 / $2.00, resets 2026-12-01); ask a Space Admin to adjust your limit or switch a private Bot to a Personal Model";
  const memberLimit =
    "I could not answer: the monthly Space Model spending limit was reached (resets 2026-12-01); ask a Space Admin to adjust the limit or switch a private Bot to a Personal Model";
  const deploymentCredit =
    "I could not answer: this Space's Deployment hosted Model credit is exhausted ($1.00 / $2.00); ask your Deployment Operator for more credit or switch to a Space or Personal Model";
  const deploymentPaused =
    "I could not answer: Deployment hosted Models are paused by the Operator; switch to a Space or Personal Model or try again later";
  const computeCredit =
    "this Space's Deployment Hosted Compute credit is exhausted ($1.00 / $2.00); ask your Deployment Operator for more credit or run the Bot on a Local Computer";
  const computePaused =
    "Hosted Computers are paused by the Deployment Operator; try again later or ask your Operator to resume them";
  const computeOwnerLimit =
    "this Bot's Hosted Computer has reached its owner's monthly Space spending limit; ask the Computer's owner or a Space Admin";
  const deploymentSuspended =
    "I could not answer: this Space's Deployment hosted Model access is suspended by the Operator; switch to a Space or Personal Model or contact your Operator";
  const computeSuspended =
    "this Space's Deployment Hosted Compute access is suspended by the Operator; ask your Deployment Operator or run the Bot on a Local Computer";

  it("distinguishes monthly limits from Deployment credit and Hosted Compute", () => {
    expect(quotaFailureOf("quota_exceeded", ownerLimit)).toBe("member_limit");
    expect(quotaFailureOf("quota_exceeded", memberLimit)).toBe("member_limit_other");
    expect(quotaFailureOf("quota_exceeded", deploymentCredit)).toBe("deployment_credit");
    expect(
      quotaFailureOf(
        "quota_exceeded",
        "I could not answer: your Account credits are exhausted (1,000 / 2,000 credits); check Credits in Console or switch to a Space or Personal Model",
      ),
    ).toBe("deployment_credit");
    expect(
      quotaFailureOf(
        "quota_exceeded",
        "I could not answer: Account credits for this request are exhausted; check Credits in Console or switch to a Space or Personal Model",
      ),
    ).toBe("deployment_credit");
    expect(quotaFailureOf("quota_exceeded", deploymentPaused)).toBe("deployment_paused");
    expect(quotaFailureOf("quota_exceeded", deploymentSuspended)).toBe("deployment_suspended");
    expect(
      quotaFailureOf(
        "quota_exceeded",
        "I could not answer: cannot verify Space spending quota right now; please try again",
      ),
    ).toBe("deployment_unavailable");
    expect(quotaFailureOf(undefined, computeCredit)).toBe("compute_credit");
    expect(
      quotaFailureOf(
        undefined,
        "your Account credits are exhausted (1,000 / 2,000 credits); check Credits in Console or run the Bot on a Local Computer",
      ),
    ).toBe("compute_credit");
    expect(
      quotaFailureOf(
        undefined,
        "this Bot's Hosted Computer cannot run because its owner's Account credits are exhausted; ask the Computer's owner or run the Bot on a Local Computer",
      ),
    ).toBe("compute_credit");
    expect(quotaFailureOf(undefined, computePaused)).toBe("compute_paused");
    expect(quotaFailureOf(undefined, computeSuspended)).toBe("compute_suspended");
    expect(quotaFailureOf(undefined, computeOwnerLimit)).toBe("compute_owner_limit");
    expect(
      quotaFailureOf(
        undefined,
        "this Hosted Computer reached your monthly Space spending limit ($1.00 / $2.00, resets 2026-12-01); ask a Space Admin to raise your limit or stop the Computer",
      ),
    ).toBe("compute_member_limit");
    expect(
      quotaFailureOf(
        undefined,
        "cannot verify Hosted Compute spending quota right now; please try again",
      ),
    ).toBe("compute_unavailable");
  });

  it("keeps unrelated failures and other stable codes out of quota wording", () => {
    expect(quotaFailureOf(null, "the shell exited with code 1")).toBeNull();
    expect(quotaFailureOf("auth_failed", deploymentCredit)).toBeNull();
    expect(
      quotaFailureOf(
        null,
        'I could not answer: this Space enforces monthly spending limits, and Model "m1" has no configured price; ask a Space Admin to set its price or mark it Free ($0) in Settings -> Models',
      ),
    ).toBeNull();
  });

  it("never sends a Space Owner or Admin to a Space Admin for Deployment credit", () => {
    expect(quotaFailureKey("member_limit", true)).toBe("chat.failure.quota.member_limit_admin");
    expect(quotaFailureKey("member_limit", false)).toBe("chat.failure.quota.member_limit");
    expect(quotaFailureKey("member_limit_other", true)).toBe(
      "chat.failure.quota.member_limit_other_admin",
    );
    expect(quotaFailureKey("member_limit_other", false)).toBe(
      "chat.failure.quota.member_limit_other_member",
    );
    expect(quotaFailureKey("deployment_credit", true)).toBe(
      "chat.failure.quota.deployment_credit_admin",
    );
    expect(quotaFailureKey("deployment_credit", false)).toBe(
      "chat.failure.quota.deployment_credit_member",
    );
    expect(quotaFailureKey("compute_credit", true)).toBe("chat.failure.quota.compute_credit_admin");
    expect(quotaFailureKey("compute_credit", false)).toBe(
      "chat.failure.quota.compute_credit_member",
    );
    expect(quotaFailureKey("deployment_paused", true)).toBe(
      "chat.failure.quota.deployment_paused_admin",
    );
    expect(quotaFailureKey("deployment_paused", false)).toBe(
      "chat.failure.quota.deployment_paused_member",
    );
    expect(quotaFailureKey("deployment_suspended", true)).toBe(
      "chat.failure.quota.deployment_suspended_admin",
    );
    expect(quotaFailureKey("deployment_suspended", false)).toBe(
      "chat.failure.quota.deployment_suspended_member",
    );
    expect(quotaFailureKey("deployment_unavailable", true)).toBe(
      "chat.failure.quota.deployment_unavailable",
    );
    expect(quotaFailureKey("compute_member_limit", true)).toBe(
      "chat.failure.quota.compute_member_limit_admin",
    );
    expect(quotaFailureKey("compute_member_limit", false)).toBe(
      "chat.failure.quota.compute_member_limit",
    );
    expect(quotaFailureKey("compute_owner_limit", true)).toBe(
      "chat.failure.quota.compute_owner_limit_admin",
    );
    expect(quotaFailureKey("compute_owner_limit", false)).toBe(
      "chat.failure.quota.compute_owner_limit_member",
    );
    expect(quotaFailureKey("compute_suspended", true)).toBe(
      "chat.failure.quota.compute_suspended_admin",
    );
    expect(quotaFailureKey("compute_suspended", false)).toBe(
      "chat.failure.quota.compute_suspended_member",
    );
    expect(quotaFailureKey("compute_unavailable", true)).toBe(
      "chat.failure.quota.compute_unavailable",
    );
  });

  it("offers the support link only to an Admin and labels credit versus access states", () => {
    expect(quotaFailureOffersSupport("deployment_credit", true)).toBe(true);
    expect(quotaFailureOffersSupport("deployment_credit", false)).toBe(true);
    expect(quotaFailureOffersSupport("deployment_suspended", true)).toBe(true);
    expect(quotaFailureOffersSupport("deployment_unavailable", true)).toBe(false);
    expect(quotaFailureOffersSupport("compute_credit", true)).toBe(true);
    expect(quotaFailureOffersSupport("compute_paused", true)).toBe(true);
    expect(quotaFailureOffersSupport("compute_suspended", true)).toBe(true);
    expect(quotaFailureOffersSupport("compute_owner_limit", true)).toBe(false);
    expect(quotaFailureOffersSupport("member_limit", true)).toBe(false);
    expect(quotaFailureOffersSupport("compute_member_limit", true)).toBe(false);
    expect(quotaSupportLabelKey("deployment_credit")).toBe("credit.requestMore");
    expect(quotaSupportLabelKey("compute_credit")).toBe("credit.requestMore");
    expect(quotaSupportLabelKey("deployment_paused")).toBe("credit.contactOperator");
    expect(quotaSupportLabelKey("deployment_suspended")).toBe("credit.contactOperator");
    expect(quotaSupportLabelKey("compute_paused")).toBe("credit.contactOperator");
    expect(quotaSupportLabelKey("compute_suspended")).toBe("credit.contactOperator");
  });
});

describe("offlineFailureBelongsToComputer", () => {
  it("assigns a Run-level failure to the Home and a named action to its Computer", () => {
    expect(offlineFailureBelongsToComputer(run("offline"), "p1", "p1")).toBe(true);
    expect(offlineFailureBelongsToComputer(run("offline"), "p1", "p2")).toBe(false);
    const remote = run(null, [
      {
        step: 1,
        action: "a1",
        tool: "shell",
        status: "failed",
        error: "offline",
        image: null,
        computer: "p2",
      } as RunActivity["actions"][number],
    ]);
    expect(offlineFailureBelongsToComputer(remote, "p1", "p1")).toBe(false);
    expect(offlineFailureBelongsToComputer(remote, "p2", "p2")).toBe(true);
    // A Run-level error is often recorded alongside the action that failed;
    // the action's Computer still decides whose failure it is.
    const remoteWithRunError = {
      ...remote,
      error: "Studio Laptop is offline, so nothing can run there now",
    };
    expect(offlineFailureBelongsToComputer(remoteWithRunError, "p1", "p1")).toBe(false);
    expect(offlineFailureBelongsToComputer(remoteWithRunError, "p2", "p2")).toBe(true);
  });

  it("reads an action with no Computer as the Home", () => {
    const legacy = run(null, [
      {
        step: 1,
        action: "a1",
        tool: "shell",
        status: "failed",
        error: "offline",
        image: null,
      },
    ]);
    expect(offlineFailureBelongsToComputer(legacy, "p1", "p1")).toBe(true);
  });
});

describe("isTransientRunFailure", () => {
  it("classifies transient provider faults and output-limit cuts as retryable", () => {
    expect(isTransientRunFailure("provider_unavailable")).toBe(true);
    expect(isTransientRunFailure("rate_limited")).toBe(true);
    expect(isTransientRunFailure("stream_ended")).toBe(true);
    expect(isTransientRunFailure("empty_reply")).toBe(true);
    expect(isTransientRunFailure("truncated")).toBe(true);

    expect(isTransientRunFailure("auth_failed")).toBe(false);
    expect(isTransientRunFailure("request_rejected")).toBe(false);
    expect(isTransientRunFailure("context_too_long")).toBe(false);
    expect(isTransientRunFailure("filtered")).toBe(false);
    expect(isTransientRunFailure("budget_exceeded")).toBe(false);
    expect(isTransientRunFailure("quota_exceeded")).toBe(false);
    expect(isTransientRunFailure(null)).toBe(false);
    expect(isTransientRunFailure(undefined)).toBe(false);
  });
});

describe("budgetFailureOf and budgetFailureCopy", () => {
  it("parses wall-clock and action limit sentences into localized, non-quota copy", () => {
    const wallClock =
      "I stopped this run at its next safe point because it reached its wall-clock limit: 3731.533s elapsed (limit: 3600s).";
    expect(budgetFailureOf(wallClock)).toEqual({
      kind: "wall_clock",
      elapsedSeconds: 3731.533,
      limitSeconds: 3600,
    });
    expect(budgetFailureCopy(wallClock, "zh-CN")).toEqual({
      key: "chat.failure.budget_exceeded.wall_clock",
      params: { limit: "1 小时" },
    });
    expect(budgetFailureCopy(wallClock, "en-US")).toEqual({
      key: "chat.failure.budget_exceeded.wall_clock",
      params: { limit: "1h" },
    });

    const actions =
      "I stopped this run at its next safe point because it reached its Action limit: actions used: 200 (limit: 200).";
    expect(budgetFailureOf(actions)).toEqual({ kind: "actions", used: 200, limit: 200 });
    expect(budgetFailureCopy(actions, "zh-CN")).toEqual({
      key: "chat.failure.budget_exceeded.actions",
      params: { limit: 200 },
    });

    expect(budgetFailureOf("unrelated")).toBeNull();
    expect(budgetFailureCopy(null, "zh-CN")).toEqual({ key: "chat.failure.budget_exceeded" });

    // Prefixed and limit-less wrap-up fallback sentences stay recognized cleanly
    // without matching double-prefixed strings.
    expect(budgetFailureOf(`I could not answer: ${wallClock}`)).toEqual({
      kind: "wall_clock",
      elapsedSeconds: 3731.533,
      limitSeconds: 3600,
    });
    expect(
      failureCodeOf(
        null,
        "I stopped this run at its next safe point because it reached its wall-clock limit.",
      ),
    ).toBe("budget_exceeded");
    expect(
      failureCodeOf(
        null,
        "I stopped this run at its next safe point because it reached its Action limit.",
      ),
    ).toBe("budget_exceeded");
    expect(failureCodeOf(null, `I could not answer: I could not answer: ${wallClock}`)).toBeNull();
  });

  it("routes background work budget copy to the honest Bot handoff keys", () => {
    const wallClock =
      "I stopped this run at its next safe point because it reached its wall-clock limit: 3600s elapsed (limit: 3600s).";
    expect(budgetFailureCopy(wallClock, "zh-CN", { subagent: true })).toEqual({
      key: "chat.failure.subagent_budget_exceeded.wall_clock",
      params: { limit: "1 小时" },
    });
    expect(budgetFailureCopy(wallClock, "en-US", { subagent: true })).toEqual({
      key: "chat.failure.subagent_budget_exceeded.wall_clock",
      params: { limit: "1h" },
    });
    const actions =
      "I stopped this run at its next safe point because it reached its Action limit: actions used: 1000 (limit: 1000).";
    expect(budgetFailureCopy(actions, "zh-CN", { subagent: true })).toEqual({
      key: "chat.failure.subagent_budget_exceeded.actions",
      params: { limit: 1000 },
    });
    expect(budgetFailureCopy(actions, "en-US", { subagent: true })).toEqual({
      key: "chat.failure.subagent_budget_exceeded.actions",
      params: { limit: 1000 },
    });
    expect(budgetFailureCopy("unrelated", "zh-CN", { subagent: true })).toEqual({
      key: "chat.failure.subagent_budget_exceeded",
    });
    // The main Run copy is unchanged when the option is absent or false.
    expect(budgetFailureCopy(wallClock, "zh-CN")).toEqual({
      key: "chat.failure.budget_exceeded.wall_clock",
      params: { limit: "1 小时" },
    });
    expect(budgetFailureCopy(actions, "en-US", { subagent: false })).toEqual({
      key: "chat.failure.budget_exceeded.actions",
      params: { limit: 1000 },
    });
  });
});
