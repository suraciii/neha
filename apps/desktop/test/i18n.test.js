// The shell's pure locale and time-zone rules: what may be saved, how the
// system language list is read, and that both message tables stay complete.
const assert = require("node:assert/strict");
const { test } = require("node:test");

const {
  CHINESE_TIME_ZONES,
  detectSystemTimeZone,
  formatComputerStatus,
  matchSupportedLocale,
  messages,
  resolveLocale,
  resolveSystemLocale,
  validTimeZone,
} = require("../src/i18n");

// Formatting helpers are copy too. Exercise both populated and fallback
// branches with synthetic arguments; unknown update channels may return their
// fallback verbatim, so never feed external user data into this gate.
function messageLeaves(value, path = "messages") {
  const leaves = [];
  const walk = (inner, innerPath) => {
    if (typeof inner === "string") {
      leaves.push([innerPath, inner]);
    } else if (typeof inner === "function") {
      for (const [label, argument] of [
        ["X", "X"],
        ["empty", ""],
      ]) {
        const result = inner(...Array.from({ length: inner.length }, () => argument));
        walk(result, `${innerPath}(${label})`);
      }
    } else if (inner !== null && typeof inner === "object") {
      for (const [key, child] of Object.entries(inner)) walk(child, `${innerPath}.${key}`);
    }
  };
  walk(value, path);
  return leaves;
}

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

test("a neutral or missing system language falls back to Chinese only in a Chinese-region zone", () => {
  assert.deepEqual(
    [...CHINESE_TIME_ZONES],
    [
      "Asia/Shanghai",
      "Asia/Chongqing",
      "Asia/Harbin",
      "Asia/Urumqi",
      "Asia/Hong_Kong",
      "Asia/Macau",
      "Asia/Taipei",
    ],
  );
  for (const zone of CHINESE_TIME_ZONES) {
    assert.equal(resolveSystemLocale(["C"], undefined, zone), "zh-CN", zone);
  }
  assert.equal(resolveSystemLocale(["C"], "POSIX", "Asia/Shanghai"), "zh-CN");
  assert.equal(resolveSystemLocale(["POSIX"], "en-US", "Asia/Shanghai"), "zh-CN");
  assert.equal(resolveSystemLocale(["POSIX"], undefined, "Asia/Shanghai"), "zh-CN");
  assert.equal(resolveSystemLocale([], undefined, "Asia/Shanghai"), "zh-CN");
  assert.equal(resolveSystemLocale(undefined, "C", "Asia/Shanghai"), "zh-CN");
  assert.equal(resolveSystemLocale(["C.UTF-8"], undefined, "Asia/Shanghai"), "zh-CN");
  assert.equal(resolveSystemLocale(["C"], undefined, "America/New_York"), "en-US");
  assert.equal(resolveSystemLocale(["C"], undefined, "UTC"), "en-US");
  assert.equal(resolveSystemLocale(["C"], undefined, null), "en-US");

  // An explicit English preference or a real non-Chinese language keeps English.
  assert.equal(resolveSystemLocale(["en-US"], "zh-CN", "Asia/Shanghai"), "en-US");
  assert.equal(resolveSystemLocale(["en-GB"], undefined, "Asia/Shanghai"), "en-US");
  assert.equal(resolveSystemLocale(["fr-FR"], "en-US", "Asia/Shanghai"), "en-US");
  assert.equal(resolveSystemLocale(["fr-FR", "zh-Hans-CN"], "en-US", "Asia/Shanghai"), "zh-CN");

  assert.equal(resolveLocale(null, ["C"], "POSIX", "Asia/Shanghai"), "zh-CN");
  assert.equal(resolveLocale(null, "C", undefined, "Asia/Shanghai"), "zh-CN");
  assert.equal(resolveLocale(null, "en-GB", undefined, "Asia/Shanghai"), "en-US");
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

test("the Chinese native messages use the product's Chinese terms and avoid retired terms", () => {
  // Cover plurals and letter case. Placeholders and quoted data are data, not
  // copy, so `{computer}` or a code span must not trip the gate.
  const forbidden = /\b(?:Workspaces?|Canvase?s?|Vaults?|Primary|Subagents?|Computers?)\b/i;
  const retiredChinese = /计算机|凭据|群聊|子代理|运维|候选名单/;
  const withoutData = (text) =>
    text
      .replace(/\{[^}]*\}/g, " ")
      .replace(/`[^`]*`/g, " ")
      .replace(/https?:\/\/\S+/g, " ");
  // Space is never localized into 空间; only disk-space phrasing may use it.
  const withoutDiskSpace = (text) => text.replace(/(?:磁盘|存储|可用|剩余)空间/g, " ");
  for (const [path, text] of messageLeaves(messages("zh-CN"), "zh-CN")) {
    assert.equal(retiredChinese.test(text), false, `${path}: ${text}`);
    assert.equal(withoutDiskSpace(text).includes("空间"), false, `${path}: ${text}`);
    assert.equal(forbidden.test(withoutData(text)), false, `${path}: ${text}`);
  }
});

test("updateUnsupportedMessage covers every update channel in both locales", () => {
  const expected = {
    "en-US": {
      development: "This is a development build. Automatic updates are unavailable.",
      unsupported: "This build does not support automatic updates.",
      nightly: "This is a test build. Automatic updates are unavailable.",
    },
    "zh-CN": {
      development: "这是开发版，无法使用自动更新。",
      unsupported: "此版本不支持自动更新。",
      nightly: "这是测试版，无法使用自动更新。",
    },
  };
  for (const locale of ["en-US", "zh-CN"]) {
    const copy = messages(locale);
    for (const reason of ["development", "unsupported", "nightly"]) {
      assert.equal(
        copy.updateUnsupportedMessage(reason, "fallback message"),
        expected[locale][reason],
        `${locale} ${reason}`,
      );
    }
    // An unknown reason falls back to the Space's message, or to empty text.
    assert.equal(
      copy.updateUnsupportedMessage("future-channel", "fallback message"),
      "fallback message",
    );
    assert.equal(copy.updateUnsupportedMessage("future-channel"), "");
  }
});

test("formatComputerStatus localizes the tray and menu status labels", () => {
  const statuses = [
    ["Offline", "离线"],
    ["Online", "在线"],
    ["Pairing", "配对中"],
    ["Being watched remotely", "正在被远程查看"],
    ["Controlled remotely", "正在被远程控制"],
    ["Online (3 Spaces)", "在线（3 个 Space）"],
    ["In use by your Local Space", "正被 本地 Space 使用"],
    ["In use by a Space", "正被 某个 Space 使用"],
    ["In use by Ada, Bob", "正被 Ada、Bob 使用"],
    ["In use by Ada, your Local Space", "正被 Ada、本地 Space 使用"],
    ["Unknown status", "Unknown status"],
  ];
  for (const [status, localized] of statuses) {
    assert.equal(formatComputerStatus(status, "zh-CN"), localized, status);
    assert.equal(formatComputerStatus(status, "en-US"), status, status);
  }
});

test("native pairing dialogs use Add wording in both locales", () => {
  const english = messages("en-US");
  assert.equal(english.pairConnect, "Add this computer");
  assert.equal(english.pairMessage, "Add this computer to this Space?");

  const chinese = messages("zh-CN");
  assert.equal(chinese.pairConnect, "添加这台电脑");
  assert.equal(chinese.pairMessage, "把这台电脑添加到当前 Space？");
  assert.ok(chinese.pairDetail("https://space.example", "/work").includes("Space 地址："));
});

test("native shell copy uses calm user-facing language in both locales", () => {
  for (const locale of ["en-US", "zh-CN"]) {
    const copy = messages(locale);
    const leaves = messageLeaves(copy, locale);
    assert.ok(leaves.length > 0, `${locale} has message copy`);
    for (const [path, text] of leaves) {
      assert.equal(/[!！]/.test(text), false, `${path}: ${text}`);
    }
    // The older keys stay present for callers that still reference them.
    assert.equal(
      copy.logsLabel("/tmp/neha-desktop.log"),
      `${locale === "zh-CN" ? "日志：" : "Logs: "}/tmp/neha-desktop.log`,
    );
  }
});
