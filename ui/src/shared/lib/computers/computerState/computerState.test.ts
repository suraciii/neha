import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { setLocale } from "@/shared/i18n";
import { adminHostedWorkerState, hostedWorkerState, hostedWorkerStateLabel } from "./computerState";

const hosted = {
  kind: "hosted",
  online: false,
  asleep: false,
  starting: false,
};

describe("hostedWorkerState", () => {
  beforeEach(() => {
    flush(() => setLocale("en-US"));
  });

  afterEach(() => {
    flush(() => setLocale("en-US"));
  });

  it("labels a restoring Workspace apart from Setting up in both languages", () => {
    const restoring = { ...hosted, starting: true, restoring: true };
    expect(hostedWorkerState(restoring, true)).toBe("restoring");
    expect(hostedWorkerState(restoring)).toBe("restoring");
    expect(hostedWorkerStateLabel("restoring")).toBe("Restoring working directory");
    expect(hostedWorkerStateLabel("starting")).toBe("Setting up");

    flush(() => setLocale("zh-CN"));
    expect(hostedWorkerStateLabel("restoring")).toBe("正在恢复工作目录");
    expect(hostedWorkerStateLabel("starting")).toBe("启动中");
  });

  it("keeps the ordinary state when restoring is absent or false", () => {
    expect(hostedWorkerState({ ...hosted, starting: true }, true)).toBe("starting");
    expect(hostedWorkerState({ ...hosted, starting: true, restoring: false }, true)).toBe(
      "starting",
    );
    // A Space that predates the field omits it; the row is unchanged.
    expect(hostedWorkerState({ ...hosted, asleep: true }, true)).toBe("asleep");
    expect(hostedWorkerState({ ...hosted, online: true }, true)).toBe("awake");
  });

  it("prefers restoring over the record's ordinary phase flags", () => {
    // A restore can be reported while the phase flags still read asleep.
    expect(hostedWorkerState({ ...hosted, asleep: true, restoring: true }, true)).toBe("restoring");
    expect(
      adminHostedWorkerState({
        online: false,
        asleep: true,
        starting: false,
        restoring: true,
      }),
    ).toBe("restoring");
    expect(adminHostedWorkerState({ online: false, asleep: true, starting: false })).toBe("asleep");
  });
});
