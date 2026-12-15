import { describe, expect, it, vi } from "vitest";
import { ProtocolError } from "@/shared/api";
import type { WriteOutcome } from "@/shared/lib/errors";
import { type BotActionsDeps, createBotActions } from "./botActions";

function harness(outcome: WriteOutcome) {
  const updateBotOutcome = vi.fn(async () => outcome);
  const actions = createBotActions({ updateBotOutcome } as unknown as BotActionsDeps);
  return { actions, updateBotOutcome };
}

describe("Bot working folder", () => {
  it("keeps the folder refusal inline instead of in the pane banner", async () => {
    const refused: WriteOutcome = {
      ok: false,
      error: new ProtocolError("invalid_argument", "a working directory must be absolute"),
    };
    const { actions, updateBotOutcome } = harness(refused);

    await expect(actions.saveBotWorkingDir(" /missing/folder ")).resolves.toBe(refused);
    expect(updateBotOutcome).toHaveBeenCalledWith(
      { working_dir: "/missing/folder" },
      { surfaceError: false },
    );
  });

  it("clears the folder with the same inline refusal contract", async () => {
    const saved: WriteOutcome = { ok: true };
    const { actions, updateBotOutcome } = harness(saved);

    await expect(actions.saveBotWorkingDir(null)).resolves.toBe(saved);
    expect(updateBotOutcome).toHaveBeenCalledWith(
      { clear_working_dir: true },
      { surfaceError: false },
    );
  });
});
