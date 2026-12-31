import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  clearQuotaDismissals,
  dismissQuotaBanner,
  isQuotaBannerDismissed,
} from "./sessionQuotaDismissals";

beforeEach(() => {
  sessionStorage.clear();
  clearQuotaDismissals();
});

afterEach(() => {
  sessionStorage.clear();
  clearQuotaDismissals();
});

describe("quota banner dismissal memory", () => {
  it("remembers a reason per account and context and lets a new reason speak", () => {
    expect(isQuotaBannerDismissed("u1", "h1", "credit-low")).toBe(false);
    dismissQuotaBanner("u1", "h1", "credit-low");
    expect(isQuotaBannerDismissed("u1", "h1", "credit-low")).toBe(true);
    expect(isQuotaBannerDismissed("u1", "h1", "credit-exhausted")).toBe(false);
    expect(isQuotaBannerDismissed("u1", "h2", "credit-low")).toBe(false);
    expect(isQuotaBannerDismissed("u2", "h1", "credit-low")).toBe(false);
  });

  it("clears every remembered dismissal for the session", () => {
    dismissQuotaBanner("u1", "h1", "credit-low");
    dismissQuotaBanner("u2", "h2", "credit-paused");
    clearQuotaDismissals();
    expect(isQuotaBannerDismissed("u1", "h1", "credit-low")).toBe(false);
    expect(isQuotaBannerDismissed("u2", "h2", "credit-paused")).toBe(false);
  });
});
