import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { create } from "fontkit";
import { flush } from "solid-js";
import { describe, expect, it } from "vitest";
import { standingRelative } from "@/pages/chat/model/standing";
import { catalogs, setLocale } from "@/shared/i18n";
import { ZH_VENDOR_DISPLAY_NAMES } from "@/shared/lib/domain/cnProviders";
import { dateTimeLabel, dayLabel } from "@/shared/lib/format";
import { formatMicroUsd, MICRO_USD_PER_USD } from "@/shared/lib/usage";

describe("bundled font formats", () => {
  it("stores every bundled .woff2 font with a real WOFF2 header", () => {
    for (const file of ["NotoSansSC-subset.woff2", "Inter-latin.woff2", "GeistMono-latin.woff2"]) {
      const bytes = readFileSync(resolve(process.cwd(), "public/fonts", file));
      expect(bytes.subarray(0, 4).toString("ascii"), file).toBe("wOF2");
    }
  });
});

describe("bundled CJK font", () => {
  it("covers every non-ASCII character in the Chinese catalog", () => {
    const font = create(
      readFileSync(resolve(process.cwd(), "public/fonts/NotoSansSC-subset.woff2")),
    );
    const dateSamples = [
      new Date(),
      ...Array.from({ length: 7 }, (_, index) => new Date(2026, 10, 22 + index, 12)),
      new Date("2026-12-18T23:17:00.000Z"),
      new Date("2025-01-02T03:04:00.000Z"),
    ];
    const now = Date.parse("2026-12-18T12:00:00.000Z");
    // The Chinese UI also renders literal vendor names and the approximate
    // yuan prefix outside the catalogs; they must come from the bundled face
    // too, not fall back to a system font.
    flush(() => setLocale("zh-CN"));
    let moneyMarks: string[];
    try {
      moneyMarks = [formatMicroUsd(MICRO_USD_PER_USD), formatMicroUsd(1), formatMicroUsd(0)];
    } finally {
      flush(() => setLocale("en-US"));
    }
    const generated = [
      ...dateSamples.map((date) => dayLabel(date.toISOString(), "zh-CN")),
      ...dateSamples.map((date) => dateTimeLabel(date.toISOString(), "zh-CN", "Asia/Shanghai")),
      ...[-30_000, -300_000, -7_200_000, -86_400_000, 172_800_000].map((offset) =>
        standingRelative(new Date(now + offset).toISOString(), now, "zh-CN"),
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
    if (!("hasGlyphForCodePoint" in font)) {
      throw new Error("the bundled font is a collection, not a single font");
    }
    const missing = [...characters].filter(
      (char) => !font.hasGlyphForCodePoint(char.codePointAt(0) ?? 0),
    );
    expect(missing).toEqual([]);
  });
});

describe("bundled Latin font", () => {
  it("covers every non-CJK character the catalogs use", () => {
    // Inter carries the interface; a character the bundled file does not hold
    // would silently fall back to another face, so the catalogs' punctuation
    // and symbols are checked against the bundled bytes.
    const font = create(readFileSync(resolve(process.cwd(), "public/fonts/Inter-latin.woff2")));
    if (!("hasGlyphForCodePoint" in font)) {
      throw new Error("the bundled font is a collection, not a single font");
    }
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
    const font = create(readFileSync(resolve(process.cwd(), "public/fonts/GeistMono-latin.woff2")));
    if (!("hasGlyphForCodePoint" in font)) {
      throw new Error("the bundled font is a collection, not a single font");
    }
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
});
