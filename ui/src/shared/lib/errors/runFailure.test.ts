import { describe, expect, it } from "vitest";
import type { RunActivity } from "@/shared/api";
import {
  failureCodeOf,
  failureLooksLikeModel,
  failureLooksLikeOfflineComputer,
  offlineFailureBelongsToComputer,
  quotaFailureKey,
  quotaFailureOf,
  quotaFailureOffersSupport,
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

  it("distinguishes monthly limits from Deployment credit and Hosted Compute", () => {
    expect(quotaFailureOf("quota_exceeded", ownerLimit)).toBe("member_limit");
    expect(quotaFailureOf("quota_exceeded", memberLimit)).toBe("member_limit");
    expect(quotaFailureOf("quota_exceeded", deploymentCredit)).toBe("deployment_credit");
    expect(quotaFailureOf("quota_exceeded", deploymentPaused)).toBe("deployment_paused");
    expect(quotaFailureOf(undefined, computeCredit)).toBe("compute_credit");
    expect(quotaFailureOf(undefined, computePaused)).toBe("compute_paused");
    expect(
      quotaFailureOf(
        undefined,
        "this Hosted Computer reached your monthly Space spending limit ($1.00 / $2.00, resets 2026-12-01); ask a Space Admin to raise your limit or stop the Computer",
      ),
    ).toBe("compute_member_limit");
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
    expect(quotaFailureKey("member_limit", true)).toBe("chat.failure.quota.member_limit");
  });

  it("offers the support link only to an Admin for credit failures", () => {
    expect(quotaFailureOffersSupport("deployment_credit", true)).toBe(true);
    expect(quotaFailureOffersSupport("deployment_credit", false)).toBe(false);
    expect(quotaFailureOffersSupport("compute_credit", true)).toBe(true);
    expect(quotaFailureOffersSupport("compute_paused", true)).toBe(true);
    expect(quotaFailureOffersSupport("member_limit", true)).toBe(false);
    expect(quotaFailureOffersSupport("compute_member_limit", true)).toBe(false);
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
