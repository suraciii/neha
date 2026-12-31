import { describe, expect, it } from "vitest";
import { ProtocolError } from "@/shared/api";
import { ApiError } from "@/shared/http";
import { t } from "@/shared/i18n";
import { boardCommandError } from "./errors";

describe("boardCommandError", () => {
  it("maps conflict revision-exhausted refusals to revisionExhausted instead of canvasConflict", () => {
    expect(
      boardCommandError(new ApiError(409, "conflict", "the Canvas revision is exhausted")),
    ).toBe(t("boards.error.revisionExhausted"));
    expect(
      boardCommandError(new ProtocolError("conflict", "the Canvas revision is exhausted")),
    ).toBe(t("boards.error.revisionExhausted"));
  });

  it("still maps stale Canvas revision conflicts to canvasConflict", () => {
    expect(boardCommandError(new ApiError(409, "conflict", "stale Canvas revision 4"))).toBe(
      t("boards.error.canvasConflict"),
    );
  });
});
