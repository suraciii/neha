import { describe, expect, it } from "vitest";
import { parseLandingQuery } from "./landingTarget";

const boardId = "0190a5b0-0000-7000-8000-000000000001";
const groupId = "0190a5b0-0000-7000-8000-000000000002";
const botId = "0190a5b0-0000-7000-8000-000000000003";

describe("parseLandingQuery", () => {
  it("reads board, group, and bot landings", () => {
    expect(parseLandingQuery(`board:${boardId}`)).toEqual({ kind: "board", id: boardId });
    expect(parseLandingQuery(`group:${groupId}`)).toEqual({ kind: "group", id: groupId });
    expect(parseLandingQuery(`bot:${botId}`)).toEqual({ kind: "bot", id: botId });
  });

  it("refuses unknown kinds, bare ids, and extra parts", () => {
    expect(parseLandingQuery(null)).toBeNull();
    expect(parseLandingQuery("")).toBeNull();
    expect(parseLandingQuery(boardId)).toBeNull();
    expect(parseLandingQuery(`page:${boardId}`)).toBeNull();
    expect(parseLandingQuery(`board:${boardId}:share`)).toBeNull();
    expect(parseLandingQuery("board:not-a-uuid")).toBeNull();
    expect(parseLandingQuery(`board:${boardId.replace("-7000-", "-4000-")}`)).toBeNull();
    expect(parseLandingQuery(`board:${boardId.toUpperCase()}`)).toBeNull();
    expect(parseLandingQuery(` board:${boardId}`)).toBeNull();
  });
});
