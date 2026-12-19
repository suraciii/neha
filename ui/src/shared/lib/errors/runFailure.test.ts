import { describe, expect, it } from "vitest";
import type { RunActivity } from "@/shared/api";
import {
  failureLooksLikeModel,
  failureLooksLikeOfflineComputer,
  offlineFailureBelongsToComputer,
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
