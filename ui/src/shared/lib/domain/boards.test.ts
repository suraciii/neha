import { describe, expect, it } from "vitest";
import type { RecordEvent } from "@/shared/api";
import { revokedBoardIdForViewer } from "./boards";

function boardEvent(kind: "neha.board.deleted" | "neha.board.grant_revoked", data: object) {
  return {
    seq: "1",
    kind,
    version: 1,
    at: "2026-01-01T00:00:00.000Z",
    author: { kind: "user", id: "admin" },
    data,
  } as unknown as RecordEvent;
}

describe("revokedBoardIdForViewer", () => {
  it("matches neha.board.deleted regardless of accountId", () => {
    expect(revokedBoardIdForViewer(boardEvent("neha.board.deleted", { board: "b1" }), "u1")).toBe(
      "b1",
    );
    expect(revokedBoardIdForViewer(boardEvent("neha.board.deleted", { board: "b1" }), null)).toBe(
      "b1",
    );
  });

  it("matches neha.board.grant_revoked only for everyone or the viewer's own user principal", () => {
    expect(
      revokedBoardIdForViewer(
        boardEvent("neha.board.grant_revoked", { board: "b1", principal: { kind: "everyone" } }),
        "u1",
      ),
    ).toBe("b1");
    expect(
      revokedBoardIdForViewer(
        boardEvent("neha.board.grant_revoked", {
          board: "b1",
          principal: { kind: "user", id: "u1" },
        }),
        "u1",
      ),
    ).toBe("b1");
    expect(
      revokedBoardIdForViewer(
        boardEvent("neha.board.grant_revoked", {
          board: "b1",
          principal: { kind: "user", id: "u2" },
        }),
        "u1",
      ),
    ).toBeNull();
    expect(
      revokedBoardIdForViewer(
        boardEvent("neha.board.grant_revoked", {
          board: "b1",
          principal: { kind: "bot", id: "bot1" },
        }),
        "u1",
      ),
    ).toBeNull();
    expect(
      revokedBoardIdForViewer(
        boardEvent("neha.board.grant_revoked", {
          board: "b1",
          principal: { kind: "user", id: "u1" },
        }),
        null,
      ),
    ).toBeNull();
  });

  it("returns null for non-revocation events", () => {
    const updated = {
      seq: "2",
      kind: "neha.board.updated",
      version: 1,
      at: "2026-01-01T00:00:00.000Z",
      author: { kind: "user", id: "u1" },
      data: { board: "b1" },
    } as unknown as RecordEvent;
    expect(revokedBoardIdForViewer(updated, "u1")).toBeNull();
  });
});
