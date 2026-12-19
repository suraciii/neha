// The shell's pure locale and time-zone rules: what may be saved, how the
// system language list is read, and that both message tables stay complete.
const assert = require("node:assert/strict");
const { test } = require("node:test");

const {
  detectSystemTimeZone,
  matchSupportedLocale,
  messages,
  resolveLocale,
  resolveSystemLocale,
  validTimeZone,
} = require("../src/i18n");

test("validTimeZone keeps every name the Space can resolve, canonicalized", () => {
  for (const [input, expected] of [
    ["UTC", "UTC"],
    ["Etc/UTC", "UTC"],
    ["etc/utc", "UTC"],
    ["Asia/Shanghai", "Asia/Shanghai"],
    ["asia/shanghai", "Asia/Shanghai"],
    ["Asia/Kolkata", "Asia/Kolkata"],
    ["asia/kolkata", "Asia/Kolkata"],
    ["Europe/Kyiv", "Europe/Kyiv"],
    ["EST5EDT", "EST5EDT"],
    ["est5edt", "EST5EDT"],
    ["GMT", "GMT"],
    ["CET", "CET"],
    ["America/Ciudad_Juarez", "America/Ciudad_Juarez"],
  ]) {
    assert.equal(validTimeZone(input), expected, input);
  }
});

test("validTimeZone refuses names the Space's Rust lookup would reject", () => {
  for (const value of [
    "+08:00",
    "-05:00",
    "UTC+8",
    "GMT+8",
    "Z",
    "SystemV/EST5",
    "systemv/est5",
    "Not/A_Zone",
    "",
    "   ",
    "/Asia/Shanghai",
    "Asia//Shanghai",
    "Asia/Shanghai/Extra/Deep",
    "a".repeat(65),
  ]) {
    assert.equal(validTimeZone(value), null, JSON.stringify(value));
  }
  for (const value of [null, undefined, 42, {}, []]) {
    assert.equal(validTimeZone(value), null, String(value));
  }
});

test("matchSupportedLocale and resolveSystemLocale follow the preference order", () => {
  assert.equal(matchSupportedLocale("zh-CN"), "zh-CN");
  assert.equal(matchSupportedLocale("zh-Hans-CN"), "zh-CN");
  assert.equal(matchSupportedLocale("zh_CN"), "zh-CN");
  assert.equal(matchSupportedLocale("zh"), "zh-CN");
  assert.equal(matchSupportedLocale("en-GB"), "en-US");
  assert.equal(matchSupportedLocale("en"), "en-US");
  assert.equal(matchSupportedLocale("fr-FR"), null);
  assert.equal(matchSupportedLocale(undefined), null);

  assert.equal(resolveSystemLocale(["fr-FR", "zh-Hans-CN"], "en-US"), "zh-CN");
  assert.equal(resolveSystemLocale(["en-US", "zh-CN"], "zh-CN"), "en-US");
  assert.equal(resolveSystemLocale([], "zh-Hans-CN"), "zh-CN");
  assert.equal(resolveSystemLocale(undefined, "zh-Hans-CN"), "zh-CN");
  assert.equal(resolveSystemLocale(["ja-JP"], "ko-KR"), "en-US");
});

test("resolveLocale keeps the two-argument callers and accepts the list form", () => {
  assert.equal(resolveLocale("zh-CN", "en-US"), "zh-CN", "a saved choice always wins");
  assert.equal(resolveLocale(null, "zh-Hans-CN"), "zh-CN");
  assert.equal(resolveLocale(undefined, "en-GB"), "en-US");
  assert.equal(resolveLocale(null, ["fr-FR", "zh_CN"], "en-US"), "zh-CN");
  assert.equal(resolveLocale("en-US", ["zh-CN"], "zh-CN"), "en-US");
});

test("detectSystemTimeZone answers a valid name or null", () => {
  const zone = detectSystemTimeZone();
  assert.ok(zone === null || validTimeZone(zone) === zone);
});

test("both message tables name the same messages with the same kinds", () => {
  const english = messages("en-US");
  const chinese = messages("zh-CN");
  assert.deepEqual(Object.keys(english).sort(), Object.keys(chinese).sort());
  for (const key of Object.keys(english)) {
    assert.equal(typeof english[key], typeof chinese[key], key);
    if (typeof english[key] === "string") {
      assert.ok(english[key].length > 0, key);
      assert.ok(chinese[key].length > 0, key);
    }
  }
  // An unknown locale reads as English rather than throwing.
  assert.equal(messages("fr-FR"), english);
});

test("the Chinese native menus use the same Space term as the rest of the product", () => {
  const chinese = messages("zh-CN");
  assert.equal(chinese.menuSpaces, "Space");
  assert.equal(chinese.menuYourSpaces, "你的 Space");
});

test("the Chinese native messages use the product's Chinese terms and never say 计算机", () => {
  const forbidden = /\b(?:Workspace|Canvas|Vault|Primary|Subagent|Computer)\b|计算机/;
  const seen = [];
  const walk = (value, path) => {
    if (typeof value === "string") {
      seen.push([path, value]);
    } else if (typeof value === "function") {
      // Native messages include formatting helpers; each one accepts plain
      // placeholder arguments, so call it to inspect the words it produces.
      const result = value(...Array.from({ length: value.length }, () => "X"));
      walk(result, `${path}()`);
    } else if (value !== null && typeof value === "object") {
      for (const [key, inner] of Object.entries(value)) walk(inner, `${path}.${key}`);
    }
  };
  walk(messages("zh-CN"), "zh-CN");
  for (const [path, text] of seen) {
    assert.equal(forbidden.test(text), false, `${path}: ${text}`);
  }
});

test("native pairing dialogs use Add wording in both locales", () => {
  const english = messages("en-US");
  assert.equal(english.pairConnect, "Add this computer");
  assert.equal(english.pairMessage, "Add this computer to this Space?");

  const chinese = messages("zh-CN");
  assert.equal(chinese.pairConnect, "添加这台电脑");
  assert.equal(chinese.pairMessage, "将这台电脑添加到这个 Space？");
});

test("native dialog failures use calm user-facing copy", () => {
  const stringKeys = [
    "archiveTitle",
    "archiveMessage",
    "updateFailedTitle",
    "updateFailedMessage",
    "releaseNotesFailedTitle",
    "releaseNotesFailedMessage",
    "startFailureTitle",
    "startFailureDefault",
    "loadFailedTitle",
    "loadFailedMessage",
  ];
  for (const locale of ["en-US", "zh-CN"]) {
    const copy = messages(locale);
    for (const key of stringKeys) {
      assert.equal(typeof copy[key], "string", `${locale} ${key}`);
      assert.ok(copy[key].length > 0, `${locale} ${key}`);
      assert.equal(/[!！]/.test(copy[key]), false, `${locale} ${key}`);
    }
    // The older keys stay present for callers that still reference them.
    assert.equal(copy.logsLabel("/tmp/neha-desktop.log"), `${locale === "zh-CN" ? "日志：" : "Logs: "}/tmp/neha-desktop.log`);
  }
});
