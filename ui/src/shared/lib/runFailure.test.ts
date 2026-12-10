import { describe, expect, it } from "vitest";
import { failureLooksLikeModel } from "./runFailure";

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
