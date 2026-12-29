import { describe, expect, it } from "vitest";
import type { EntityRefKind } from "@/shared/api";
import {
  findBareEntityIds,
  formatEntityLink,
  isReadableEntityLabel,
  parseEntityLink,
  splitBareEntityIds,
} from "./entityLink";

const ID = "0190a5b0-1234-7abc-8def-1234567890ab";
const OTHER = "01a2badf-226b-7770-9c89-89afef9eaf16";
const THIRD = "01a2ba11-90c4-7120-a118-50e1c9a00002";

const KINDS: EntityRefKind[] = ["thread", "task", "group", "board", "page", "file", "bot"];

function uuidv7(prefix: number): string {
  const head = prefix.toString(16).padStart(8, "0");
  return `${head}-1234-7abc-8def-1234567890ab`;
}

describe("parseEntityLink", () => {
  it("parses and formats every supported entity kind", () => {
    for (const kind of KINDS) {
      const formatted = formatEntityLink(kind, ID);
      expect(formatted).toBe(`neha:${kind}/${ID}`);
      expect(parseEntityLink(formatted)).toEqual({ kind, id: ID });
    }
  });

  it("rejects deep links, wrong casing, version 4, bad variants, and extra parts", () => {
    expect(parseEntityLink(`neha://thread/${ID}`)).toBeNull();
    expect(parseEntityLink(`neha:user/${ID}`)).toBeNull();
    expect(parseEntityLink(`neha:thread/${ID.toUpperCase()}`)).toBeNull();
    expect(parseEntityLink("neha:thread/0190a5b0-1234-4abc-8def-1234567890ab")).toBeNull();
    expect(parseEntityLink("neha:thread/0190a5b0-1234-7abc-7def-1234567890ab")).toBeNull();
    expect(parseEntityLink(`neha:thread/${ID}?x=1`)).toBeNull();
    expect(parseEntityLink(`neha:thread/${ID}#frag`)).toBeNull();
    expect(parseEntityLink(`neha:thread/${ID}extra`)).toBeNull();
    expect(parseEntityLink(`neha:thread/${ID}\n`)).toBeNull();
    expect(parseEntityLink(`neha:thread/${ID}\u200b`)).toBeNull();
    expect(parseEntityLink(`neha:thread/${ID}\u202e`)).toBeNull();
    expect(parseEntityLink(`neha:thread/${ID}\u0000`)).toBeNull();
  });

  it("rejects non-strings, empty values, and over-long input", () => {
    expect(parseEntityLink(null)).toBeNull();
    expect(parseEntityLink(undefined)).toBeNull();
    expect(parseEntityLink(42)).toBeNull();
    expect(parseEntityLink("")).toBeNull();
    expect(parseEntityLink(`neha:thread/${ID}${" ".repeat(30)}`)).toBeNull();
  });
});

describe("findBareEntityIds", () => {
  it("finds canonical lowercase UUIDv7 values bounded by non-hex characters", () => {
    const text = `原本在 ${ID} 里推进，另见（${OTHER}）。`;
    expect(findBareEntityIds(text)).toEqual([ID, OTHER]);
  });

  it("rejects v4, uppercase, wrong variants, and embedded hex/hyphen tokens", () => {
    expect(findBareEntityIds("0190a5b0-1234-4abc-8def-1234567890ab")).toEqual([]);
    expect(findBareEntityIds(ID.toUpperCase())).toEqual([]);
    expect(findBareEntityIds("0190a5b0-1234-7abc-7def-1234567890ab")).toEqual([]);
    expect(findBareEntityIds(`f${ID}`)).toEqual([]);
    expect(findBareEntityIds(`${ID}a`)).toEqual([]);
    expect(findBareEntityIds(`${ID}-suffix`)).toEqual([]);
    expect(findBareEntityIds(`prefix-${ID}`)).toEqual([]);
    expect(findBareEntityIds(`prefix_${ID}_suffix`)).toEqual([ID]);
  });

  it("deduplicates in first-seen order and honors the limit", () => {
    const text = `${OTHER} ${ID} ${OTHER}`;
    expect(findBareEntityIds(text)).toEqual([OTHER, ID]);
    const many = Array.from({ length: 20 }, (_, index) => uuidv7(index + 1)).join(" ");
    expect(findBareEntityIds(many)).toHaveLength(16);
    expect(findBareEntityIds(many)[0]).toBe(uuidv7(1));
    expect(findBareEntityIds(many, 3)).toEqual([uuidv7(1), uuidv7(2), uuidv7(3)]);
    expect(findBareEntityIds(many, 0)).toEqual([]);
    expect(findBareEntityIds(many, -2)).toEqual([]);
  });

  it("splits segments while keeping repeated references and raw text intact", () => {
    const text = `a ${ID} b ${ID} c`;
    expect(splitBareEntityIds(text)).toEqual([
      { type: "text", value: "a " },
      { type: "ref", id: ID },
      { type: "text", value: " b " },
      { type: "ref", id: ID },
      { type: "text", value: " c" },
    ]);
    expect(splitBareEntityIds("plain text")).toEqual([{ type: "text", value: "plain text" }]);
    expect(splitBareEntityIds(`x ${THIRD}`, 0)).toEqual([{ type: "text", value: `x ${THIRD}` }]);
  });

  it("upgrades only whitelisted bare ids when a Message whitelist is supplied", () => {
    const text = `a ${ID} b ${THIRD} c ${ID}`;
    expect(splitBareEntityIds(text, 16, new Set([ID]))).toEqual([
      { type: "text", value: "a " },
      { type: "ref", id: ID },
      { type: "text", value: ` b ${THIRD} c ` },
      { type: "ref", id: ID },
    ]);
    expect(splitBareEntityIds(text, 16, new Set())).toEqual([{ type: "text", value: text }]);
  });
});

describe("isReadableEntityLabel", () => {
  it("rejects empty, UUID, target-id, and neha URI labels", () => {
    expect(isReadableEntityLabel(undefined, ID)).toBe(false);
    expect(isReadableEntityLabel("  ", ID)).toBe(false);
    expect(isReadableEntityLabel(ID, ID)).toBe(false);
    expect(isReadableEntityLabel(OTHER, ID)).toBe(false);
    expect(isReadableEntityLabel(ID, OTHER)).toBe(false);
    expect(isReadableEntityLabel(`neha:thread/${ID}`, ID)).toBe(false);
    expect(isReadableEntityLabel(`NEHA:thread/${ID}`, ID)).toBe(false);
    expect(isReadableEntityLabel("neha: not a uri")).toBe(false);
    expect(isReadableEntityLabel("Design review", ID)).toBe(true);
  });
});
