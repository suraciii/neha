import { flush } from "solid-js";
import { beforeEach, describe, expect, it } from "vitest";
import { setLocale, t } from "@/shared/i18n";
import { botStateOf } from "./botState";

beforeEach(() => flush(() => setLocale("en-US")));

describe("botStateOf", () => {
  it("hides 0/N plan progress while working until at least one entry is done", () => {
    expect(botStateOf({ status: "working", progress: { done: 0, total: 6 } }).text).toBe(
      t("chat.working"),
    );
    expect(botStateOf({ status: "working", progress: { done: 2, total: 6 } }).text).toBe(
      t("chat.working.plan", { done: 2, total: 6 }),
    );
  });
});
