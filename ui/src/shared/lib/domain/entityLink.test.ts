import { describe, expect, it } from "vitest";
import type { EntityRefKind } from "@/shared/api";
import {
  buildThreadLink,
  findBareEntityIds,
  formatEntityLink,
  isReadableEntityLabel,
  parseEntityLink,
  parseSameOriginSpaceLink,
  splitBareEntityIds,
  splitInlineEntityTokens,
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

describe("buildThreadLink", () => {
  it("prefers a stable HTTPS origin and falls back to the permanent internal URI", () => {
    expect(buildThreadLink("g1", ID, "https://neha.example")).toBe(
      `https://neha.example/?chat=g1&thread=${ID}`,
    );
    expect(buildThreadLink("g1", ID, "https://neha.example:443/path")).toBe(
      `https://neha.example/?chat=g1&thread=${ID}`,
    );
    // A non-HTTPS origin and the jsdom HTTP location cannot produce a stable
    // web link, so the internal URI is copied instead.
    expect(buildThreadLink("g1", ID, "http://localhost:7337")).toBe(`neha:thread/${ID}`);
    expect(buildThreadLink("g1", ID, "https://localhost:8443")).toBe(`neha:thread/${ID}`);
    expect(buildThreadLink("g1", ID, "https://127.0.0.1:8443")).toBe(`neha:thread/${ID}`);
    expect(buildThreadLink("g1", ID, "https://[::1]:8443")).toBe(`neha:thread/${ID}`);
    expect(buildThreadLink("g1", ID)).toBe(`neha:thread/${ID}`);
  });
});

describe("parseSameOriginSpaceLink", () => {
  const allowed = ["https://neha.example"];
  const url = `https://neha.example/?chat=${OTHER}&thread=${ID}`;

  it("parses a same-origin root Thread link and strips sentence punctuation", () => {
    expect(parseSameOriginSpaceLink(url, allowed)).toEqual({ kind: "thread", id: ID });
    expect(
      parseSameOriginSpaceLink(`HTTPS://NEHA.Example/?thread=${ID}&chat=${OTHER}`, allowed),
    ).toEqual({ kind: "thread", id: ID });
    for (const suffix of [".", ",", ")", "。", "，", "？", "）", "》"]) {
      expect(parseSameOriginSpaceLink(`${url}${suffix}`, allowed)).toEqual({
        kind: "thread",
        id: ID,
      });
    }
    expect(
      parseSameOriginSpaceLink(`http://localhost:7337/?chat=${OTHER}&thread=${ID}`, [
        "http://localhost:7337",
      ]),
    ).toEqual({ kind: "thread", id: ID });
  });

  it("rejects cross-origin, malformed, uppercase, UUIDv4, and non-root links", () => {
    const cases = [
      `https://other.example/?chat=${OTHER}&thread=${ID}`,
      `http://neha.example/?chat=${OTHER}&thread=${ID}`,
      `https://neha.example:8443/?chat=${OTHER}&thread=${ID}`,
      `https://neha.example/chat/?chat=${OTHER}&thread=${ID}`,
      `https://neha.example/?chat=${OTHER}&thread=${ID}#frag`,
      `https://neha.example/?chat=${OTHER}`,
      `https://neha.example/?thread=${ID}`,
      `https://neha.example/?chat=${OTHER}&thread=${ID}&extra=1`,
      `https://neha.example/?chat=${OTHER}&chat=${OTHER}&thread=${ID}`,
      `https://neha.example/?chat=evil&chat=${OTHER}&thread=${ID}`,
      `https://neha.example/?chat=${OTHER}&thread=evil&thread=${ID}`,
      `https://neha.example/?chat=${OTHER}&thread=${ID.toUpperCase()}`,
      `https://neha.example/?chat=${OTHER}&thread=0190a5b0-1234-4abc-8def-1234567890ab`,
      `https://user@neha.example/?chat=${OTHER}&thread=${ID}`,
      `neha://thread/${ID}`,
    ];
    for (const raw of cases) {
      expect(parseSameOriginSpaceLink(raw, allowed), raw).toBeNull();
    }
    expect(parseSameOriginSpaceLink(url, ["https://other.example"])).toBeNull();
  });
});

describe("splitInlineEntityTokens", () => {
  const allowed = ["https://neha.example"];

  it("keeps fenced code and inline backticks verbatim as code segments", () => {
    const fence = "```\nneha:thread/" + ID + "\n```";
    const text = `see \`https://neha.example/?chat=${OTHER}&thread=${ID}\` and\n\n${fence}\nand https://neha.example/?chat=${OTHER}&thread=${ID}。`;
    const segments = splitInlineEntityTokens(text, { allowedOrigins: allowed });
    expect(segments.filter((segment) => segment.type === "code")).toEqual([
      { type: "code", value: `\`https://neha.example/?chat=${OTHER}&thread=${ID}\`` },
      { type: "code", value: `${fence}\n` },
    ]);
    expect(segments.filter((segment) => segment.type === "entityLink")).toEqual([
      { type: "entityLink", kind: "thread", id: ID },
    ]);
    expect(segments.at(-1)).toEqual({ type: "text", value: "。" });
  });

  it("matches bare neha URIs before bare UUIDv7 candidates", () => {
    const segments = splitInlineEntityTokens(`x neha:thread/${ID} y ${OTHER}`, {
      allowedOrigins: [],
      bareLimit: 16,
    });
    expect(segments).toEqual([
      { type: "text", value: "x " },
      { type: "entityLink", kind: "thread", id: ID },
      { type: "text", value: " y " },
      { type: "bareEntityId", id: OTHER },
    ]);
    expect(
      segments.some((segment) => segment.type === "text" && segment.value.includes("neha:thread/")),
    ).toBe(false);
  });

  it("parses explicit entity labels and same-origin links while keeping external links plain", () => {
    const sameOrigin = `https://neha.example/?chat=${OTHER}&thread=${ID}`;
    expect(
      splitInlineEntityTokens(`[这次的改动](neha:thread/${ID})`, { allowedOrigins: allowed }),
    ).toEqual([{ type: "entityLink", kind: "thread", id: ID, label: "这次的改动" }]);
    expect(splitInlineEntityTokens(`[标签](${sameOrigin})`, { allowedOrigins: allowed })).toEqual([
      { type: "entityLink", kind: "thread", id: ID, label: "标签" },
    ]);
    const external = "[site](https://example.com/a) https://other.example/?chat=x";
    expect(splitInlineEntityTokens(external, { allowedOrigins: allowed })).toEqual([
      { type: "text", value: external },
    ]);
    expect(splitInlineEntityTokens(`see ${sameOrigin}。`, { allowedOrigins: allowed })).toEqual([
      { type: "text", value: "see " },
      { type: "entityLink", kind: "thread", id: ID },
      { type: "text", value: "。" },
    ]);
    expect(
      splitInlineEntityTokens(`请看${sameOrigin}，帮我看看`, { allowedOrigins: allowed }),
    ).toEqual([
      { type: "text", value: "请看" },
      { type: "entityLink", kind: "thread", id: ID },
      { type: "text", value: "，帮我看看" },
    ]);
  });

  it("skips Markdown syntax in already-parsed prose while keeping bare links", () => {
    const sameOrigin = `https://neha.example/?chat=${OTHER}&thread=${ID}`;
    const escapedCode = "`foo`";
    const escapedLink = `[label](neha:thread/${ID})`;
    const image = `![diagram](neha:thread/${ID})`;
    const source = `${escapedCode} ${escapedLink} ${image} neha:thread/${ID} ${sameOrigin}`;
    expect(
      splitInlineEntityTokens(source, {
        allowedOrigins: allowed,
        parseMarkdownSyntax: false,
      }),
    ).toEqual([
      { type: "text", value: `${escapedCode} ${escapedLink} ${image} ` },
      { type: "entityLink", kind: "thread", id: ID },
      { type: "text", value: " " },
      { type: "entityLink", kind: "thread", id: ID },
    ]);
    expect(
      splitInlineEntityTokens(escapedCode, {
        allowedOrigins: allowed,
        parseMarkdownSyntax: false,
      }),
    ).toEqual([{ type: "text", value: escapedCode }]);
    expect(splitInlineEntityTokens(image, { allowedOrigins: allowed })).toEqual([
      { type: "text", value: image },
    ]);
  });

  it("does not treat backslashes as Markdown escapes in already-parsed prose", () => {
    const oneBackslash = `[a\\](neha:thread/${ID})`;
    const twoBackslashes = `[a\\\\](neha:thread/${ID})`;
    for (const source of [oneBackslash, twoBackslashes]) {
      expect(
        splitInlineEntityTokens(source, {
          allowedOrigins: allowed,
          parseMarkdownSyntax: false,
        }),
        source,
      ).toEqual([{ type: "text", value: source }]);
    }
  });

  it("does not let a multiline link target swallow a same-origin link on the next line", () => {
    const sameOrigin = `https://neha.example/?chat=${OTHER}&thread=${ID}`;
    const source = `[label](https://example.com\n${sameOrigin})`;
    expect(splitInlineEntityTokens(source, { allowedOrigins: allowed })).toEqual([
      { type: "text", value: `[label](https://example.com\n` },
      { type: "entityLink", kind: "thread", id: ID },
      { type: "text", value: ")" },
    ]);
  });

  it("stays linear on pathological bare prefixes and link syntax", () => {
    expect(splitInlineEntityTokens("neha:".repeat(20_000), { allowedOrigins: allowed })).toEqual([
      { type: "text", value: "neha:".repeat(20_000) },
    ]);
    expect(
      splitInlineEntityTokens(`${"[".repeat(10_000)}a](https://example.com)`, {
        allowedOrigins: allowed,
      }),
    ).toEqual([{ type: "text", value: `${"[".repeat(10_000)}a](https://example.com)` }]);
    expect(
      splitInlineEntityTokens(`${"[a](x".repeat(5_000)})`, { allowedOrigins: allowed }),
    ).toEqual([{ type: "text", value: `${"[a](x".repeat(5_000)})` }]);
    for (const source of [`${"[a](x".repeat(5_000)}`, `${"[a](x".repeat(5_000)})`]) {
      expect(
        splitInlineEntityTokens(source, {
          allowedOrigins: allowed,
          parseMarkdownSyntax: false,
        }),
        "already-parsed prose stays literal and linear",
      ).toEqual([{ type: "text", value: source }]);
    }
  });

  it("caps bare UUIDv7 candidates, keeps repeated ones, and ignores malformed neha URIs", () => {
    const ids = Array.from({ length: 18 }, (_, index) => uuidv7(index + 1));
    const text = ids.join(" ");
    const segments = splitInlineEntityTokens(text, { allowedOrigins: [], bareLimit: 16 });
    expect(segments.filter((segment) => segment.type === "bareEntityId")).toHaveLength(16);
    const tail = segments
      .filter((segment) => segment.type === "text")
      .map((segment) => segment.value)
      .join("");
    expect(tail).toContain(ids[16] ?? "");
    expect(tail).toContain(ids[17] ?? "");
    expect(
      splitInlineEntityTokens(`${ID} ${ID}`, { allowedOrigins: [] }).filter(
        (segment) => segment.type === "bareEntityId",
      ),
    ).toHaveLength(2);
    expect(
      splitInlineEntityTokens(`neha://thread/${ID} neha:thread/${ID}extra`, {
        allowedOrigins: [],
        bareLimit: 16,
      }),
    ).toEqual([{ type: "text", value: `neha://thread/${ID} neha:thread/${ID}extra` }]);
  });
});
