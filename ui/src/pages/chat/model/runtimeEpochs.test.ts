import { describe, expect, it } from "vitest";
import { createRuntimeEpochs } from "./runtimeEpochs";

describe("createRuntimeEpochs", () => {
  it("captures each kind independently", () => {
    const epochs = createRuntimeEpochs();
    const run = epochs.run();
    const session = epochs.session();
    const navigation = epochs.navigation();
    epochs.bumpRun();
    expect(epochs.run()).toBe(run + 1);
    expect(epochs.session()).toBe(session);
    expect(epochs.navigation()).toBe(navigation);
    epochs.bumpSession();
    epochs.bumpNavigation();
    expect(epochs.run()).toBe(run + 1);
    expect(epochs.session()).toBe(session + 1);
    expect(epochs.navigation()).toBe(navigation + 1);
  });

  it("keeps a captured epoch readable after the other kinds move", () => {
    const epochs = createRuntimeEpochs();
    const captured = epochs.session();
    epochs.bumpRun();
    epochs.bumpNavigation();
    expect(epochs.session()).toBe(captured);
  });
});
