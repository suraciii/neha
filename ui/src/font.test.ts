import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { create } from "fontkit";
import { flush } from "solid-js";
import { describe, expect, it } from "vitest";
import { automationRelative } from "@/pages/chat/model/automation";
import { catalogs, setLocale } from "@/shared/i18n";
import { taskStalledAge, ZH_VENDOR_DISPLAY_NAMES } from "@/shared/lib/domain";
import { dateTimeLabel, dayLabel } from "@/shared/lib/format";
import { formatCredits, formatMicroUsd, MICRO_USD_PER_USD } from "@/shared/lib/usage";

const CJK_WEIGHTS = [
  { name: "Regular", weight: 400, cssWeight: "400" },
  { name: "Medium", weight: 500, cssWeight: "500" },
  { name: "SemiBold", weight: 600, cssWeight: "600 700" },
] as const;

const CJK_TIERS = ["core", "common", "ext"] as const;

const CJK_FONT_FILES = CJK_WEIGHTS.flatMap(({ name }) =>
  CJK_TIERS.map((tier) => `NehaSansSC-${name}-${tier}.woff2`),
);

function loadFont(file: string) {
  const font = create(readFileSync(resolve(process.cwd(), "public/fonts", file)));
  if (!("hasGlyphForCodePoint" in font)) {
    throw new Error(`${file} is a font collection, not a single font`);
  }
  return font;
}

function parseUnicodeRange(value: string): Set<number> {
  const result = new Set<number>();
  for (const part of value.split(",")) {
    const trimmed = part.trim();
    const match = trimmed.match(/^U\+([0-9A-Fa-f]+)(?:-([0-9A-Fa-f]+))?$/);
    if (!match) throw new Error(`unexpected unicode-range entry: ${trimmed}`);
    const start = Number.parseInt(match[1]!, 16);
    const end = match[2] ? Number.parseInt(match[2], 16) : start;
    for (let cp = start; cp <= end; cp += 1) result.add(cp);
  }
  return result;
}

describe("bundled font formats", () => {
  it("stores every bundled .woff2 font with a real WOFF2 header", () => {
    for (const file of ["Inter-latin.woff2", "GeistMono-latin.woff2", ...CJK_FONT_FILES]) {
      const bytes = readFileSync(resolve(process.cwd(), "public/fonts", file));
      expect(bytes.subarray(0, 4).toString("ascii"), file).toBe("wOF2");
    }
  });

  it("keeps Neha Sans SC as hinted TrueType (glyf) outlines with accurate weight classes and OFL-safe names", () => {
    for (const { name, weight } of CJK_WEIGHTS) {
      for (const tier of CJK_TIERS) {
        const file = `NehaSansSC-${name}-${tier}.woff2`;
        const bytes = readFileSync(resolve(process.cwd(), "public/fonts", file));
        // WOFF2 flavor 0x00010000 marks TrueType glyf outlines (vs 0x4F54544F "OTTO" for CFF).
        expect(bytes.readUInt32BE(4), `${file} WOFF2 flavor`).toBe(0x00010000);
        const font = loadFont(file) as {
          familyName?: string;
          fullName?: string;
          postscriptName?: string;
          "OS/2"?: { usWeightClass?: number };
          directory?: { tables?: Record<string, unknown> };
        };
        const tables = Object.keys(font.directory?.tables ?? {});
        expect(tables, `${file} includes glyf`).toContain("glyf");
        expect(tables, `${file} preserves TrueType hinting`).toEqual(
          expect.arrayContaining(["fpgm", "prep", "cvt "]),
        );
        expect(tables, `${file} is not CFF`).not.toContain("CFF ");
        expect(font["OS/2"]?.usWeightClass, `${file} OS/2.usWeightClass`).toBe(weight);
        // SIL OFL 1.1 Reserved Font Name "Plex" must not appear in derivative names.
        for (const label of [font.familyName, font.fullName, font.postscriptName]) {
          expect(label ?? "", `${file} name`).not.toMatch(/plex/i);
        }
      }
    }
  });
});

describe("bundled CJK font", () => {
  it("covers every non-ASCII character in the Chinese catalog across 400, 500, and 600 core weights", () => {
    const inter = loadFont("Inter-latin.woff2");
    const dateSamples = [
      new Date(),
      ...Array.from({ length: 7 }, (_, index) => new Date(2026, 10, 22 + index, 12)),
      new Date("2026-12-18T23:17:00.000Z"),
      new Date("2025-01-02T03:04:00.000Z"),
    ];
    const now = Date.parse("2026-12-18T12:00:00.000Z");
    // The Chinese UI also renders literal vendor names and the approximate
    // yuan prefix outside the catalogs; they must come from the bundled faces
    // too, not fall back to a system font.
    flush(() => setLocale("zh-CN"));
    let moneyMarks: string[];
    try {
      moneyMarks = [
        formatMicroUsd(MICRO_USD_PER_USD),
        formatMicroUsd(1),
        formatMicroUsd(0),
        formatCredits(MICRO_USD_PER_USD),
      ];
    } finally {
      flush(() => setLocale("en-US"));
    }
    const generated = [
      ...dateSamples.map((date) => dayLabel(date.toISOString(), "zh-CN")),
      ...dateSamples.map((date) => dateTimeLabel(date.toISOString(), "zh-CN", "Asia/Shanghai")),
      ...[-30_000, -300_000, -7_200_000, -86_400_000, 172_800_000].map((offset) =>
        automationRelative(new Date(now + offset).toISOString(), now, "zh-CN"),
      ),
      ...[-40 * 60_000, -2 * 3_600_000, -2 * 86_400_000].map((offset) =>
        taskStalledAge(new Date(now + offset).toISOString(), now, "zh-CN"),
      ),
      new Intl.DateTimeFormat("zh-CN", {
        year: "numeric",
        month: "short",
        day: "numeric",
        hour: "2-digit",
        minute: "2-digit",
        timeZone: "Asia/Shanghai",
        hour12: false,
      }).format(new Date(now)),
      ...Object.values(ZH_VENDOR_DISPLAY_NAMES),
      ...moneyMarks,
    ];
    const characters = new Set(
      [...Object.values(catalogs["zh-CN"]), ...generated]
        .join("")
        .split("")
        .filter((char) => char.charCodeAt(0) > 0x7f),
    );
    for (const { name } of CJK_WEIGHTS) {
      const core = loadFont(`NehaSansSC-${name}-core.woff2`);
      const missing = [...characters].filter((char) => {
        const cp = char.codePointAt(0) ?? 0;
        return !inter.hasGlyphForCodePoint(cp) && !core.hasGlyphForCodePoint(cp);
      });
      expect(missing, `NehaSansSC-${name}-core.woff2`).toEqual([]);
    }
  });

  it("keeps identical character sets across 400, 500, and 600 and covers GB2312 prose", () => {
    const sample = "票务需求开发助手分析数据和排错涉及敏感核心层跑轮驻守弹临互真丁十饕餮鎏青";
    const baseline = new Map<string, number[]>();
    for (const { name } of CJK_WEIGHTS) {
      const tiers = CJK_TIERS.map((tier) => {
        const font = loadFont(`NehaSansSC-${name}-${tier}.woff2`);
        const sorted = [...font.characterSet].sort((a, b) => a - b);
        const expected = baseline.get(tier);
        if (expected === undefined) {
          baseline.set(tier, sorted);
        } else {
          expect(sorted, `NehaSansSC-${name}-${tier} matches Regular characterSet`).toEqual(
            expected,
          );
        }
        return font;
      });
      const missing = [...sample].filter((char) => {
        const cp = char.codePointAt(0) ?? 0;
        return !tiers.some((font) => font.hasGlyphForCodePoint(cp));
      });
      expect(missing, `NehaSansSC-${name} combined tiers`).toEqual([]);
      const totalCodePoints = new Set(tiers.flatMap((font) => font.characterSet));
      expect(totalCodePoints.size, `NehaSansSC-${name} total code points`).toBeGreaterThan(6700);
    }
  });
});

describe("bundled Latin font", () => {
  it("covers every non-CJK character the catalogs use", () => {
    // Inter carries the interface; a character the bundled file does not hold
    // would silently fall back to another face, so the catalogs' punctuation
    // and symbols are checked against the bundled bytes.
    const font = loadFont("Inter-latin.woff2");
    const cjk = (codePoint: number) =>
      (codePoint >= 0x2e80 && codePoint <= 0x9fff) ||
      (codePoint >= 0xf900 && codePoint <= 0xfaff) ||
      (codePoint >= 0xff00 && codePoint <= 0xffef) ||
      (codePoint >= 0x3000 && codePoint <= 0x303f);
    const characters = new Set(
      Object.values(catalogs)
        .flatMap((catalog) => Object.values(catalog))
        .join("")
        .split("")
        .filter((char) => {
          const codePoint = char.codePointAt(0) ?? 0;
          return codePoint > 0x7f && !cjk(codePoint);
        }),
    );
    const missing = [...characters].filter(
      (char) => !font.hasGlyphForCodePoint(char.codePointAt(0) ?? 0),
    );
    expect(missing).toEqual([]);
  });
});

describe("bundled mono font", () => {
  it("covers printable ASCII and the machine-data punctuation the interface shows", () => {
    // Geist Mono carries commands, URLs, paths, identifiers, JSON, and code, so
    // every printable ASCII character has to be in the bundled file. The
    // non-ASCII set adds the typographic punctuation the mono surfaces put
    // around machine data: keyboard arrows (Search's ↑/↓), the ellipsis and
    // dashes of truncation and placeholders, the middle-dot separator, the
    // multiplication/close sign, curly quotes, bullets, primes, and the minus
    // sign. CJK is excluded because the mono stack falls back for Chinese.
    // GeistMono-latin.woff2 has no return glyph ↵ (U+21B5), so that character
    // also comes from the system monospace fallback.
    const font = loadFont("GeistMono-latin.woff2");
    const printableAscii = Array.from({ length: 0x7f - 0x20 }, (_, index) =>
      String.fromCodePoint(0x20 + index),
    );
    const machineDataPunctuation = "↑↓·…—–‘’“”×•−′″";
    const characters = new Set([...printableAscii, ...machineDataPunctuation]);
    const missing = [...characters].filter(
      (char) => !font.hasGlyphForCodePoint(char.codePointAt(0) ?? 0),
    );
    expect(missing).toEqual([]);
  });
});

describe("the interface font wiring", () => {
  it("declares the bundled Inter face, serves it first, and precaches it", () => {
    // Removing the face, or dropping Inter from the stack, would silently fall
    // back to another installed font while the bundle sat unused. The three
    // places must agree: the face, the stack, and the service worker's shell.
    const styles = readFileSync(
      resolve(process.cwd(), "src", "shared", "styles", "tokens.css"),
      "utf8",
    );
    expect(styles).toMatch(
      /@font-face\s*\{\s*font-family:\s*"Inter";\s*src:\s*url\("\/fonts\/Inter-latin\.woff2"\)\s*format\("woff2"\);/,
    );
    const stack = styles.match(/--font-sans:\s*([^;]+);/)?.[1] ?? "";
    expect(stack.trim().split(/\s*,\s*/)[0]).toBe('"Inter"');
    const worker = readFileSync(resolve(process.cwd(), "public", "sw.js"), "utf8");
    expect(worker).toContain('"/fonts/Inter-latin.woff2"');
    const html = readFileSync(resolve(process.cwd(), "index.html"), "utf8");
    expect(html).toMatch(
      /<link\s+rel="preload"\s+href="\/fonts\/Inter-latin\.woff2"\s+as="font"\s+type="font\/woff2"\s+crossorigin\s*\/>/,
    );
    expect(html).not.toContain("NehaSansSC");
  });

  it("declares Neha Sans SC across 400/500/600 disjoint unicode-range tiers, wires it after Inter, and precaches core", () => {
    const base = readFileSync(
      resolve(process.cwd(), "src", "shared", "styles", "base.css"),
      "utf8",
    );
    expect(base).toContain('@import "./fonts.css";');
    const fontsCss = readFileSync(
      resolve(process.cwd(), "src", "shared", "styles", "fonts.css"),
      "utf8",
    );
    const interCps = new Set(loadFont("Inter-latin.woff2").characterSet);
    const tierRanges = new Map<string, Set<number>>();
    for (const { name, cssWeight } of CJK_WEIGHTS) {
      for (const tier of CJK_TIERS) {
        const file = `/fonts/NehaSansSC-${name}-${tier}.woff2`;
        const escapedFile = file.replace(/\./g, "\\.");
        const block = fontsCss.match(
          new RegExp(
            `@font-face\\s*\\{\\s*font-family:\\s*"Neha Sans SC";\\s*src:\\s*url\\("${escapedFile}"\\)\\s*format\\("woff2"\\);\\s*font-weight:\\s*${cssWeight};[^}]*unicode-range:\\s*([^;]+);`,
          ),
        );
        expect(block, `${file} @font-face`).not.toBeNull();
        const cssSet = parseUnicodeRange(block![1]!);
        const fontSet = new Set(loadFont(`NehaSansSC-${name}-${tier}.woff2`).characterSet);
        expect(
          [...cssSet].sort((a, b) => a - b),
          `${file} unicode-range matches cmap`,
        ).toEqual([...fontSet].sort((a, b) => a - b));
        for (const cp of cssSet) {
          expect(cp, `${file} excludes ASCII`).toBeGreaterThan(0x7f);
          expect(interCps.has(cp), `${file} excludes Inter glyph U+${cp.toString(16)}`).toBe(false);
        }
        const existing = tierRanges.get(tier);
        if (existing === undefined) {
          tierRanges.set(tier, cssSet);
        } else {
          expect(cssSet.size, `${file} matches Regular tier size`).toBe(existing.size);
        }
      }
    }
    // Pairwise disjoint across core, common, ext.
    const core = tierRanges.get("core")!;
    const common = tierRanges.get("common")!;
    const ext = tierRanges.get("ext")!;
    expect([...core].filter((cp) => common.has(cp))).toEqual([]);
    expect([...core].filter((cp) => ext.has(cp))).toEqual([]);
    expect([...common].filter((cp) => ext.has(cp))).toEqual([]);

    const tokens = readFileSync(
      resolve(process.cwd(), "src", "shared", "styles", "tokens.css"),
      "utf8",
    );
    const stack = (tokens.match(/--font-sans:\s*([^;]+);/)?.[1] ?? "").trim().split(/\s*,\s*/);
    expect(stack[0]).toBe('"Inter"');
    expect(stack[1]).toBe('"Neha Sans SC"');
    const worker = readFileSync(resolve(process.cwd(), "public", "sw.js"), "utf8");
    for (const { name } of CJK_WEIGHTS) {
      expect(worker).toContain(`"/fonts/NehaSansSC-${name}-core.woff2"`);
    }
    expect(worker).not.toContain("NotoSansSC-subset.woff2");
  });

  it("declares the bundled Geist Mono face, serves it first, and precaches it", () => {
    // The code face is bundled for commands, URLs, and machine data. The face,
    // the mono stack's first family, and the service worker's precache list
    // must agree, or the browser silently falls back to a system monospace.
    const styles = readFileSync(
      resolve(process.cwd(), "src", "shared", "styles", "tokens.css"),
      "utf8",
    );
    expect(styles).toMatch(
      /@font-face\s*\{\s*font-family:\s*"Geist Mono";\s*src:\s*url\("\/fonts\/GeistMono-latin\.woff2"\)\s*format\("woff2"\);/,
    );
    const stack = styles.match(/--font-mono:\s*([^;]+);/)?.[1] ?? "";
    expect(stack.trim().split(/\s*,\s*/)[0]).toBe('"Geist Mono"');
    const worker = readFileSync(resolve(process.cwd(), "public", "sw.js"), "utf8");
    expect(worker).toContain('"/fonts/GeistMono-latin.woff2"');
  });

  it("keeps the English locale switcher off Neha Sans SC so hidden options do not fetch CJK fonts", () => {
    const css = readFileSync(
      resolve(process.cwd(), "src", "shared", "ui", "LocaleSwitch", "LocaleSwitch.css"),
      "utf8",
    );
    const match = css.match(
      /html:not\(\[lang="zh-CN"\]\)\s+\.locale-switch__select\s*\{[^}]*font-family:\s*([^;]+);/,
    );
    expect(match).toBeTruthy();
    expect(match?.[1]).not.toContain("Neha Sans SC");
  });
});
