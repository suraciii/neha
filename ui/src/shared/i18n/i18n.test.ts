import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  applyDesktopLocale,
  applyRequestedLocale,
  CHINESE_TIME_ZONES,
  catalogs,
  detectBrowserLocale,
  locale,
  localePreference,
  setLocale,
  setLocalePreference,
  systemLocale,
  t,
} from "./i18n";

function placeholders(value: string): string[] {
  return [...value.matchAll(/\{(\w+)\}/g)]
    .map((match) => match[1])
    .filter((name): name is string => name !== undefined)
    .sort();
}

// Strip data rather than copy: interpolation names, inline code, URLs, and
// example paths. A placeholder such as `{computer}` is data, not an English
// product term, and must not trip the terminology gate.
function withoutData(value: string): string {
  return value
    .replace(/\{[^}]*\}/g, " ")
    .replace(/`[^`]*`/g, " ")
    .replace(/https?:\/\/\S+/g, " ")
    .replace(/~\/[\w./~-]+/g, " ");
}

afterEach(() => {
  flush(() => applyDesktopLocale(null, "en-US"));
  localStorage.clear();
});

// Installs a shell bridge for one case and puts the window back afterwards.
function installBridge(value: unknown): () => void {
  const previous = Object.getOwnPropertyDescriptor(window, "nehaDesktop");
  Object.defineProperty(window, "nehaDesktop", {
    configurable: true,
    writable: true,
    value,
  });
  return () => {
    if (previous) Object.defineProperty(window, "nehaDesktop", previous);
    else Reflect.deleteProperty(window, "nehaDesktop");
  };
}

type SentLocale = [string | null, { initial?: boolean } | undefined];

// Replaces the no-argument Intl formatter, which is how the client asks the
// device for its zone, while explicit zones keep the real ICU rules.
function mockDeviceTimeZone(read: () => string | null): () => void {
  const original = Intl.DateTimeFormat;
  const replacement = function (
    this: unknown,
    locale?: string | string[],
    options?: Intl.DateTimeFormatOptions,
  ) {
    if (locale === undefined && options === undefined) {
      const timeZone = read();
      if (timeZone === null) throw new Error("The device cannot name a time zone.");
      return { resolvedOptions: () => ({ timeZone }) };
    }
    return locale === undefined ? new original() : new original(locale, options);
  };
  Object.defineProperty(Intl, "DateTimeFormat", {
    configurable: true,
    writable: true,
    value: replacement,
  });
  return () => {
    Object.defineProperty(Intl, "DateTimeFormat", {
      configurable: true,
      writable: true,
      value: original,
    });
  };
}

function withBrowserLanguages(
  languages: string[] | undefined,
  language: string | undefined,
  run: () => void,
): void {
  const languagesDescriptor = Object.getOwnPropertyDescriptor(window.navigator, "languages");
  const languageDescriptor = Object.getOwnPropertyDescriptor(window.navigator, "language");
  try {
    Object.defineProperty(window.navigator, "languages", {
      configurable: true,
      value: languages,
    });
    Object.defineProperty(window.navigator, "language", {
      configurable: true,
      value: language,
    });
    run();
  } finally {
    if (languagesDescriptor) {
      Object.defineProperty(window.navigator, "languages", languagesDescriptor);
    } else {
      Reflect.deleteProperty(window.navigator, "languages");
    }
    if (languageDescriptor) {
      Object.defineProperty(window.navigator, "language", languageDescriptor);
    } else {
      Reflect.deleteProperty(window.navigator, "language");
    }
  }
}

function detectedLocale(
  languages: string[] | undefined,
  language: string | undefined,
  timeZone: string | null,
): "en-US" | "zh-CN" {
  const restore = mockDeviceTimeZone(() => timeZone);
  try {
    let detected: "en-US" | "zh-CN" = "en-US";
    withBrowserLanguages(languages, language, () => {
      detected = detectBrowserLocale();
    });
    return detected;
  } finally {
    restore();
  }
}

type BootProbeOptions = {
  stored?: string | null;
  languages?: string[];
  language?: string;
  timeZone: string | null;
};

// Runs the real pre-hydration loader script against the page objects it reads,
// so a change to its locale rule fails here rather than a copy of the rule.
function probeBootLocale(options: BootProbeOptions): { lang: string; label: string } {
  const source = readFileSync(resolve(process.cwd(), "public/boot.js"), "utf8");
  const documentElement = { lang: "" };
  const label = { textContent: "" };
  const detail = { textContent: "" };
  const retry = { hidden: true, textContent: "", addEventListener: () => {} };
  const boot = {
    classList: { toggle: () => {} },
    setAttribute: () => {},
    remove: () => {},
  };
  const document = {
    readyState: "complete",
    documentElement,
    getElementById: (id: string) => {
      if (id === "boot") return boot;
      if (id === "boot-label") return label;
      if (id === "boot-detail") return detail;
      if (id === "boot-retry") return retry;
      return null;
    },
    querySelector: () => null,
    addEventListener: () => {},
  };
  const window = {
    localStorage: {
      getItem: (key: string) => (key === "neha.locale" ? (options.stored ?? null) : null),
    },
    addEventListener: () => {},
    setTimeout: () => 0,
    clearTimeout: () => {},
    setInterval: () => 0,
    clearInterval: () => {},
    location: { reload: () => {} },
  };
  const navigator = { languages: options.languages, language: options.language };
  class FakeDateTimeFormat {
    resolvedOptions() {
      if (options.timeZone === null) throw new Error("The device cannot name a time zone.");
      return { timeZone: options.timeZone };
    }
  }
  new Function("window", "document", "navigator", "Intl", source)(window, document, navigator, {
    DateTimeFormat: FakeDateTimeFormat,
  });
  return { lang: documentElement.lang, label: label.textContent };
}

describe("i18n", () => {
  it("interpolates names", () => {
    expect(t("chat.aria", { name: "Quill" })).toBe("Chat with Quill");
    flush(() => setLocale("zh-CN"));
    expect(t("chat.aria", { name: "Quill" })).toBe("与 Quill 的聊天");
  });

  it("keeps implementation-only worker and daemon terms out of both locales", () => {
    // The deployment's internal machinery never reaches the reader: a Space's
    // worker, its daemon, and the models.dev catalogue are implementation
    // words, so a visible value names the product instead.
    for (const catalog of Object.values(catalogs)) {
      for (const [key, value] of Object.entries(catalog)) {
        expect(value, key).not.toMatch(/\bworkers?\b/i);
        expect(value, key).not.toMatch(/models\.dev/i);
        expect(value, key).not.toMatch(/\bdaemons?\b/i);
      }
    }
  });

  it("names MCP plugins and official OAuth clients instead of connectors", () => {
    // CONTEXT.md retires "connector": the product says MCP plugins and
    // official OAuth clients in both locales.
    for (const catalog of Object.values(catalogs)) {
      for (const [key, value] of Object.entries(catalog)) {
        expect(value, key).not.toMatch(/\bconnectors?\b/i);
        expect(value, key).not.toContain("连接器");
      }
    }
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    expect(english["console.admin.plugins.oauth.title"]).toBe("Official OAuth clients");
    expect(chinese["console.admin.plugins.oauth.title"]).toBe("官方 OAuth 客户端");
    expect(english["console.admin.plugins.hint"]).toContain("MCP plugins");
    expect(chinese["console.admin.plugins.hint"]).toContain("MCP 插件");
  });

  it("shows the plugin index placeholder as a directory base, not an index file", () => {
    // The index reader appends /index.json to the base; a placeholder naming
    // index.json would be read as /index.json/index.json and never answer.
    for (const catalog of Object.values(catalogs)) {
      const key = "console.admin.plugins.indexes.url.placeholder";
      const value = (catalog as Record<string, string>)[key];
      expect(value, key).toBe("https://plugins.example.com/neha");
      expect(value, key).not.toMatch(/\/index\.json$/);
    }
  });

  it("keeps the English catalog free of Chinese characters", () => {
    // Every Chinese character in en-US is a leaked translation: the reader of
    // one locale never meets another locale's script.
    const cjk =
      /[\u2e80-\u2fdf\u3000-\u303f\u31c0-\u31ef\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff\ufe30-\ufe4f\uff00-\uffef]/u;
    for (const [key, value] of Object.entries(catalogs["en-US"])) {
      expect(value, key).not.toMatch(cjk);
    }
  });

  it("keeps the Chinese catalog out of whole English sentences", () => {
    // The catalog's Chinese values name the product's terms in Chinese. A value
    // that is still an English sentence means a translation was missed, and an
    // ordinary UI word mixed into a Chinese sentence is a half-done
    // translation: every Latin word that survives the literals below must be a
    // product or technical term on this list.
    const productWords = new Set([
      // Product and deployment terms.
      "AI",
      "Neha",
      "Space",
      "Spaces",
      "Bot",
      "Bots",
      "ClawBot",
      "Grok",
      "Operator",
      "Shell",
      "shell",
      "Stable",
      "Beta",
      // Protocols, formats, and machine data.
      "API",
      "AT-SPI",
      "CLI",
      "HTML",
      "http",
      "HTTP",
      "https",
      "HTTPS",
      "ID",
      "IMAP",
      "IP",
      "JSON",
      "MCP",
      "Markdown",
      "OAuth",
      // Office file formats and their product names.
      "Excel",
      "Microsoft",
      "Office",
      "PDF",
      "PowerPoint",
      "PPT",
      "Word",
      "Passkey",
      "Passkeys",
      "QR",
      "SMTP",
      "SSH",
      "TLS",
      "Token",
      "Tokens",
      "UI",
      "neha-bot",
      "URL",
      "URLs",
      "VNC",
      "Web",
      // Platform and integration names, coding agents, and example names in copy.
      "agy",
      "Android",
      // The menu item, hardware, and device names the app guidance quotes
      // verbatim; the Chinese copy keeps them in Latin script.
      "Apple",
      "Intel",
      "Safari",
      "iPhone",
      "iPad",
      "Antigravity",
      "Claude",
      "Cloudflare",
      "Caddy",
      "Code",
      "Codex",
      "Brave",
      "DeepSeek",
      "DNS",
      "Docker",
      "dsh",
      "SearXNG",
      "Tavily",
      "English",
      "Fastmail",
      "Funnel",
      "Gmail",
      "GitHub",
      "Grace",
      "Linux",
      "Linear",
      "macOS",
      "Notion",
      "OpenCode",
      "OpenRouter",
      "pi",
      "relay",
      "BotFather",
      "Sentry",
      "Start",
      "systemd",
      "Tailnet",
      "Tailscale",
      "Telegram",
      "Token",
      "Windows",
      "iOS",
      // Keys, units, and label ranges.
      "Enter",
      "Shift",
      "Home",
      "End",
      "Esc",
      "Tab",
      "Ctrl",
      "Alt",
      "Cmd",
      "ms",
      "s",
      "KB",
      "MB",
      "GB",
      "UnifiedPush",
      "USD",
      "UTC",
    ]);
    const englishOnlyKeys = new Set([
      "bot.folders.placeholder",
      "computer.permission.atspi",
      "desktop.update.version",
      "device.entry.placeholder",
      "console.admin.accounts.id",
      "console.admin.spaces.domain_placeholder",
      "console.admin.spaces.id",
      "console.create.address_placeholder",
      "console.create.custom_domain_placeholder",
      "runDetails.duration.hours",
      "runDetails.duration.minutes",
      "settings.account.phone.manualPlaceholder",
      "spaces.add.placeholder",
      "desktop.remoteAccess.relayUrlPlaceholder",
    ]);
    // A protocol's display name is its own proper noun, not a translation: the
    // value must be exactly this literal.
    const protocolLabels = new Map([
      ["settings.protocol.anthropic_messages", "Anthropic Messages"],
      ["settings.protocol.chat_completions", "Chat Completions"],
      ["settings.protocol.openai_responses", "OpenAI Responses"],
    ]);
    // Strip the literals that are data rather than copy: placeholders, code
    // spans, addresses, the deployment's file name, letter ranges, and the
    // `v` that prefixes a version placeholder.
    const withoutLiterals = (value: string): string =>
      value
        .replace(/\bv(?=\{[^}]*\})/g, " ")
        .replace(/\{[^}]*\}/g, " ")
        .replace(/`[^`]*`/g, " ")
        .replace(/https?:\/\/\S+/g, " ")
        .replace(/~\/[\w./~-]+/g, " ")
        .replace(/\boperator-token\b/g, " ")
        .replace(/\b\d+M\b/g, " ")
        .replace(/\b[A-Za-z]-[A-Za-z]\b/g, " ");
    const LATIN_WORD = /[A-Za-z][A-Za-z’']*(?:-[A-Za-z][A-Za-z’']*)*/g;
    for (const [key, value] of Object.entries(catalogs["zh-CN"])) {
      const protocol = protocolLabels.get(key);
      if (protocol !== undefined) {
        expect(value, key).toBe(protocol);
        continue;
      }
      const withoutPlaceholders = withoutLiterals(value);
      const words = withoutPlaceholders.match(LATIN_WORD) ?? [];
      if (words.length === 0) continue;
      // A format/path key may stay Latin, but a sentence is never a format:
      // two adjacent words outside the product vocabulary are a missed
      // translation, even when the key is allowlisted.
      if (
        !/[\u3400-\u9fff]/.test(withoutPlaceholders) &&
        englishOnlyKeys.has(key) &&
        !/\b[A-Za-z]{2,}\s+[A-Za-z]{2,}\b/.test(withoutPlaceholders)
      ) {
        continue;
      }
      const untranslated = words.filter((word) => !productWords.has(word));
      expect(untranslated, `${key}: ${value}`).toEqual([]);
    }
  });

  it("keeps commands and backtick placeholders out of the locale catalogs", () => {
    for (const catalog of Object.values(catalogs)) {
      for (const value of Object.values(catalog)) {
        expect(value).not.toContain("`");
        expect(value).not.toMatch(
          /\bneha\s+(?:login|computer|device|bot|chat|file|serve|authenticator)\b/i,
        );
        expect(value).not.toMatch(/<(?:origin|this Space)/i);
      }
    }
  });

  it("keeps the shipped service-worker notifications out of implementation words", () => {
    const source = readFileSync(resolve(process.cwd(), "public/sw.js"), "utf8");
    // Only the shipped copy strings, not the worker's own code or comments.
    const start = source.indexOf("const COPY = {");
    const end = source.indexOf("\n};", start);
    const copy = start >= 0 && end > start ? source.slice(start, end) : "";
    expect(copy).not.toMatch(/Standing Work/);
    expect(copy).not.toMatch(/凭据/);
    expect(copy).not.toMatch(/models\.dev/i);
    expect(copy).not.toMatch(/\b(?:workers?|daemons?)\b/i);
  });

  it("keeps catalog keys and interpolation placeholders in parity", () => {
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    expect(Object.keys(chinese).sort()).toEqual(Object.keys(english).sort());
    for (const key of Object.keys(english)) {
      expect(placeholders(chinese[key] ?? ""), key).toEqual(placeholders(english[key] ?? ""));
    }
  });

  it("keeps implementation copy out of the client", () => {
    expect(t("auth.password.hint")).not.toContain("byte");
    flush(() => setLocale("zh-CN"));
    expect(t("boards.error.personalModel")).toContain("个人模型");
    expect(t("boards.tab.canvas")).toBe("画布");
  });

  it("uses Specific members and member language throughout Bot sharing", () => {
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    const expectedEnglish = {
      "bot.access.onlyYou": "Only you",
      "bot.access.ownerOnly": "Only the owner",
      "bot.access.named": "Specific members",
      "bot.access.namedUsers": "Specific members: {names}",
      "bot.access.named.empty": "No other members in this Space.",
      "bot.share.find.aria": "Find all members",
      "bot.access.picker.search": "Search members",
      "bot.access.picker.noMatch": "No member matches.",
      "bot.access.save.error.fallback": "Not saved. Your selection is kept. Currently: {access}.",
      "bot.share.state.named": "Shared with {names}",
    };
    const expectedChinese = {
      "bot.access.onlyYou": "仅自己",
      "bot.access.ownerOnly": "仅所有者",
      "bot.access.named": "指定成员",
      "bot.access.namedUsers": "指定成员：{names}",
      "bot.access.named.empty": "Space 中没有其他成员。",
      "bot.share.find.aria": "查找全部成员",
      "bot.access.picker.search": "搜索成员",
      "bot.access.picker.noMatch": "没有匹配的成员。",
      "bot.access.save.error.fallback": "没能保存，已选成员保留。当前：{access}。",
      "bot.share.state.named": "已与{names}共用",
    };
    for (const [key, value] of Object.entries(expectedEnglish)) {
      expect(english[key], key).toBe(value);
    }
    for (const [key, value] of Object.entries(expectedChinese)) {
      expect(chinese[key], key).toBe(value);
    }
    for (const [key, value] of Object.entries(english)) {
      if (key.startsWith("bot.access.")) {
        expect(withoutData(value), key).not.toMatch(/\bUsers?\b/i);
      }
    }
    for (const [key, value] of Object.entries(chinese)) {
      if (key.startsWith("bot.access.")) expect(value, key).not.toContain("共享成员");
    }
  });

  it("uses the product's Chinese terms and never says 计算机", () => {
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    // Cover plurals and letter case: a half-translated "Vaults" or
    // "workspace" is the same missed translation as its singular form.
    const forbidden = /\b(?:Workspaces?|Canvase?s?|Vaults?|Primary|Subagents?|Computers?)\b/i;
    for (const [key, value] of Object.entries(chinese)) {
      expect(value, key).not.toContain("计算机");
      expect(value, key).not.toContain("受污点");
      expect(withoutData(value), key).not.toMatch(forbidden);
      // The Primary Bot is 主 Bot and a credential is 凭证: the retired
      // 主助手 / 凭据 wording and a bare 助手 for the Bot never come back.
      expect(value, key).not.toMatch(/主助手|凭据/);
      if (key !== "package.keywords.coding") expect(value, key).not.toContain("助手");
    }
    expect(chinese["bot.computer.workspace"]).toBe("工作目录");
    expect(chinese["canvas.title"]).toBe("画布");
    expect(chinese["vault.title"]).toBe("凭证库");
    expect(chinese["settings.channels.target.follow"]).toBe("恢复跟随主 Bot");
    expect(chinese["chat.subagent.label"]).toBe("子任务");
    expect(chinese["bot.tabs"]).toBe("Bot 详情");
  });

  it("calls Automations 自动化 in Chinese and keeps 定时 for times", () => {
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    expect(chinese["bot.sidebar.schedule"]).toBe("自动化");
    expect(chinese["bot.sidebar.schedule.create"]).toBe("新建自动化");
    expect(chinese["bot.sidebar.schedule.error"]).toBe("自动化未能更新，请重试。");
    expect(chinese["chat.sidebar.scheduleDraft"]).toBe("请帮我创建一个自动化：");
    expect(chinese["settings.channels.sync.smart.note"]).toContain("自动化");
    for (const key of [
      "bot.sidebar.schedule",
      "bot.sidebar.schedule.create",
      "bot.sidebar.schedule.error",
      "chat.sidebar.scheduleDraft",
      "settings.channels.sync.smart.note",
    ]) {
      expect(chinese[key], key).not.toContain("定时任务");
    }
    // A scheduled time still names the time, not an Automation.
    expect(chinese["bot.standing.skip.stale"]).toContain("原定时间");
    expect(chinese["automations.spacePausedPersonal"]).not.toContain("Space");
  });

  it("keeps the Model policy exits in the product's Space terms", () => {
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    // The Space is never localized into 空间, and the Blocked personal-Model
    // copy names the Space Admin exactly.
    expect(chinese["chat.onboarding.contactAdmin"]).toContain("Space 管理员");
    for (const key of [
      "chat.onboarding.contactAdmin",
      "chat.onboarding.personalDisabledNoSpace",
      "bot.model.personalDisabled.hint",
      "bot.model.personalDisabled.empty",
    ]) {
      expect(chinese[key], key).toContain("Space");
      expect(chinese[key], key).not.toContain("空间");
    }
    expect(chinese["chat.onboarding.personalDisabledNoSpace"]).toContain("个人模型");
    expect(english["chat.onboarding.personalDisabledNoSpace"]).toContain("Personal Models");
    expect(chinese["bot.model.personalDisabled.hint"]).toContain("个人模型");
    expect(chinese["bot.model.personalDisabled.empty"]).toContain("个人模型");
    expect(chinese["bot.model.empty.member"]).toContain("Space 管理员");
    expect(chinese["bot.model.empty.personal"]).toContain("Space 管理员");
    expect(chinese["bot.model.default"]).toBe("Space 默认");
    expect(chinese["bot.model.follow"]).toBe("跟随 Space 默认模型");
    expect(chinese["roster.new.blocked.admin"]).toBe("需先配置 Space 默认模型");
    expect(chinese["roster.new.blocked.member"]).toContain("Space 管理员");
    expect(chinese["bots.new.personalModel"]).toContain("Space 未设默认模型");
  });

  it("keeps retired Chinese wordings and technical leaks out of the catalogs", () => {
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    // The Space is never localized into 空间: the word is only the disk space
    // a full disk lacks, so a key may use it while its English says so.
    const diskSpaceKeys = new Set([
      "desktop.update.error.backupFailed",
      "desktop.remoteAccess.tokenSaveFailed",
    ]);
    for (const key of diskSpaceKeys) expect(english[key], key).toMatch(/disk space/i);
    // The Group is 群组; 群聊 is only how a messaging channel names the outside
    // group chats it ignores.
    const outsideGroupChatKeys = new Set(["settings.channels.telegram.pair.instructions"]);
    for (const key of outsideGroupChatKeys) expect(english[key], key).toContain("Group chats");
    for (const [key, value] of Object.entries(chinese)) {
      if (!diskSpaceKeys.has(key)) expect(value, key).not.toContain("空间");
      if (!outsideGroupChatKeys.has(key)) expect(value, key).not.toContain("群聊");
      // A Subagent is 子任务, the Operator is 部署管理员, and the Board is 看板.
      expect(value, key).not.toMatch(/子代理|运维|候选名单/);
    }
    // An English "solo Groups or Boards" keeps its Board in Chinese, and the
    // Board settings name the Board they change.
    const boardKeys = new Map([
      ["settings.computers.policy.allow.hint", /Boards/],
      ["boards.settings.partialTitle", /Board/],
      ["boards.settings.bots", /Board/],
    ]);
    for (const [key, englishTerm] of boardKeys) {
      expect(english[key], key).toMatch(englishTerm);
      expect(chinese[key], key).toContain("看板");
    }
    // Neither reader meets the deployment's home path, a protocol status
    // placeholder, a shell command, or the browser word for a sign-in session.
    for (const catalog of Object.values(catalogs)) {
      for (const [key, value] of Object.entries(catalog)) {
        expect(value, key).not.toMatch(/\.config\/neha\b/);
        expect(value, key).not.toMatch(/\bHTTP\s*\{\w*\}/);
        expect(value, key).not.toMatch(/neha deployment backup/i);
        expect(value, key).not.toMatch(/\bcookies?\b/i);
      }
    }
  });

  it("names the plugin screens' object a plugin in both locales", () => {
    // CONTEXT.md retires "package": the reader browses and installs plugins,
    // and an index or an archive is a plugin's. Key names keep their history;
    // the values do not. Chinese keeps 包 for other words (包括, 面包), so its
    // gate covers the plugin screens' keys only.
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    for (const [key, value] of Object.entries(chinese)) {
      if (/^(?:browse|package|plugins)\./.test(key)) expect(value, key).not.toContain("包");
    }
    for (const [key, value] of Object.entries(english)) {
      expect(value.replace(/\bpackage managers?\b/gi, ""), key).not.toMatch(/\bpackages?\b/i);
    }
  });

  it("remembers the chosen locale", () => {
    flush(() => setLocale("zh-CN"));
    expect(localStorage.getItem("neha.locale")).toBe("zh-CN");
    flush(() => setLocale("en-US"));
    expect(localStorage.getItem("neha.locale")).toBe("en-US");
  });

  it("updates the document language", () => {
    flush(() => setLocale("en-US"));
    expect(document.documentElement.lang).toBe("en-US");
    flush(() => setLocale("zh-CN"));
    expect(locale()).toBe("zh-CN");
    expect(document.documentElement.lang).toBe("zh-CN");
  });

  it("syncs locale changes with the desktop shell bridge when present", () => {
    const sent: Array<[string, { initial?: boolean } | undefined]> = [];
    const previous = window.nehaDesktop;
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      writable: true,
      value: {
        setLocale: (value: string, options?: { initial?: boolean }) => {
          sent.push([value, options]);
        },
      },
    });
    try {
      flush(() => setLocale("zh-CN"));
      flush(() => setLocale("en-US"));
    } finally {
      if (previous === undefined) Reflect.deleteProperty(window, "nehaDesktop");
      else {
        Object.defineProperty(window, "nehaDesktop", {
          configurable: true,
          writable: true,
          value: previous,
        });
      }
    }
    expect(sent).toEqual([
      ["zh-CN", undefined],
      ["en-US", undefined],
    ]);
  });

  it("applies a shell-requested locale without writing localStorage or bouncing over IPC", () => {
    const sent: string[] = [];
    localStorage.setItem("neha.locale", "en-US");
    const previous = window.nehaDesktop;
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      writable: true,
      value: {
        setLocale: (value: string) => {
          sent.push(value);
        },
      },
    });
    try {
      flush(() => applyRequestedLocale("zh-CN"));
      expect(locale()).toBe("zh-CN");
      expect(document.documentElement.lang).toBe("zh-CN");
      expect(localStorage.getItem("neha.locale")).toBe("en-US");
      expect(sent).toEqual([]);
    } finally {
      if (previous === undefined) Reflect.deleteProperty(window, "nehaDesktop");
      else {
        Object.defineProperty(window, "nehaDesktop", {
          configurable: true,
          writable: true,
          value: previous,
        });
      }
      flush(() => setLocale("en-US"));
    }
  });

  it("matches the browser's languages in preference order", () => {
    const languages = Object.getOwnPropertyDescriptor(window.navigator, "languages");
    const language = Object.getOwnPropertyDescriptor(window.navigator, "language");
    const setBrowserLanguages = (values: string[], fallback: string) => {
      Object.defineProperty(window.navigator, "languages", { configurable: true, value: values });
      Object.defineProperty(window.navigator, "language", { configurable: true, value: fallback });
    };
    try {
      // A device whose first choice is untranslated keeps looking.
      setBrowserLanguages(["fr-FR", "zh-Hans-CN"], "fr-FR");
      expect(detectBrowserLocale()).toBe("zh-CN");
      setBrowserLanguages(["fr-FR", "en-GB", "zh-CN"], "fr-FR");
      expect(detectBrowserLocale()).toBe("en-US");
      // An empty list falls back to navigator.language.
      setBrowserLanguages([], "zh-TW");
      expect(detectBrowserLocale()).toBe("zh-CN");
      // A browser without a preferred tag still matches.
      setBrowserLanguages(["zh_CN"], "zh_CN");
      expect(detectBrowserLocale()).toBe("zh-CN");
      // Nothing supported falls back to English.
      setBrowserLanguages(["ja-JP"], "ja-JP");
      expect(detectBrowserLocale()).toBe("en-US");
    } finally {
      if (languages) Object.defineProperty(window.navigator, "languages", languages);
      else Reflect.deleteProperty(window.navigator, "languages");
      if (language) Object.defineProperty(window.navigator, "language", language);
      else Reflect.deleteProperty(window.navigator, "language");
    }
  });

  it("falls back to Chinese only for neutral browser languages in a Chinese-region zone", () => {
    expect([...CHINESE_TIME_ZONES]).toEqual([
      "Asia/Shanghai",
      "Asia/Chongqing",
      "Asia/Harbin",
      "Asia/Urumqi",
      "Asia/Hong_Kong",
      "Asia/Macau",
      "Asia/Taipei",
    ]);
    for (const zone of CHINESE_TIME_ZONES) {
      expect(detectedLocale(["C"], undefined, zone), zone).toBe("zh-CN");
    }
    expect(detectedLocale(["C"], undefined, "Asia/Shanghai")).toBe("zh-CN");
    expect(detectedLocale(["POSIX"], undefined, "Asia/Shanghai")).toBe("zh-CN");
    expect(detectedLocale(["C.UTF-8"], undefined, "Asia/Shanghai")).toBe("zh-CN");
    expect(detectedLocale([], "C", "Asia/Shanghai")).toBe("zh-CN");
    expect(detectedLocale([], undefined, "Asia/Shanghai")).toBe("zh-CN");
    expect(detectedLocale(undefined, undefined, "Asia/Shanghai")).toBe("zh-CN");
    expect(detectedLocale(["C"], undefined, "America/New_York")).toBe("en-US");
    expect(detectedLocale(["C"], undefined, "UTC")).toBe("en-US");
    expect(detectedLocale(["C"], undefined, null)).toBe("en-US");

    // An explicit English preference or a real non-Chinese language keeps English.
    expect(detectedLocale(["en-US"], undefined, "Asia/Shanghai")).toBe("en-US");
    expect(detectedLocale(["en-GB", "zh-CN"], undefined, "Asia/Shanghai")).toBe("en-US");
    expect(detectedLocale(["ja-JP"], undefined, "Asia/Shanghai")).toBe("en-US");
    expect(detectedLocale(["fr-FR", "zh-Hans-CN"], undefined, "Asia/Shanghai")).toBe("zh-CN");
  });

  it("gives the pre-hydration boot screen the same neutral-language time-zone fallback", () => {
    const chineseBoot = probeBootLocale({
      stored: null,
      languages: ["C"],
      timeZone: "Asia/Shanghai",
    });
    expect(chineseBoot).toEqual({ lang: "zh-CN", label: "正在打开 Space…" });
    for (const zone of CHINESE_TIME_ZONES) {
      expect(
        probeBootLocale({ stored: null, languages: ["POSIX"], timeZone: zone }).lang,
        zone,
      ).toBe("zh-CN");
    }
    expect(
      probeBootLocale({ stored: null, languages: [], language: "C", timeZone: "Asia/Taipei" }).lang,
    ).toBe("zh-CN");
    expect(
      probeBootLocale({ stored: null, languages: undefined, timeZone: "Asia/Shanghai" }).lang,
    ).toBe("zh-CN");
    expect(
      probeBootLocale({ stored: null, languages: ["en-US"], timeZone: "Asia/Shanghai" }).lang,
    ).toBe("en-US");
    expect(
      probeBootLocale({ stored: null, languages: ["C"], timeZone: "America/New_York" }).lang,
    ).toBe("en-US");
    expect(
      probeBootLocale({ stored: null, languages: ["ja-JP"], timeZone: "Asia/Shanghai" }).lang,
    ).toBe("en-US");
    // A saved language always wins over both the device list and the zone.
    expect(
      probeBootLocale({ stored: "en-US", languages: ["C"], timeZone: "Asia/Shanghai" }).lang,
    ).toBe("en-US");
    expect(
      probeBootLocale({ stored: "zh-CN", languages: ["en-US"], timeZone: "America/New_York" }).lang,
    ).toBe("zh-CN");
  });

  it("keeps a chosen language or returns to following the system", () => {
    const system = systemLocale();
    const sent: SentLocale[] = [];
    const restore = installBridge({
      setLocale: (value: string | null, options?: { initial?: boolean }) => {
        sent.push([value, options]);
      },
      getPreferences: async () => null,
    });
    try {
      flush(() => setLocalePreference("zh-CN"));
      expect(locale()).toBe("zh-CN");
      expect(localePreference()).toBe("zh-CN");
      expect(localStorage.getItem("neha.locale")).toBe("zh-CN");

      flush(() => setLocalePreference("system"));
      expect(localePreference()).toBe("system");
      expect(locale()).toBe(system);
      expect(localStorage.getItem("neha.locale")).toBeNull();
      expect(sent).toEqual([
        ["zh-CN", undefined],
        [null, undefined],
      ]);
    } finally {
      restore();
    }
  });

  it("applies the desktop's saved language without answering it", () => {
    const sent: SentLocale[] = [];
    const restore = installBridge({
      setLocale: (value: string | null, options?: { initial?: boolean }) => {
        sent.push([value, options]);
      },
      getPreferences: async () => null,
    });
    try {
      localStorage.setItem("neha.locale", "en-US");
      flush(() => applyDesktopLocale("zh-CN", "zh-CN"));
      expect(locale()).toBe("zh-CN");
      expect(localePreference()).toBe("zh-CN");
      expect(systemLocale()).toBe("zh-CN");
      expect(document.documentElement.lang).toBe("zh-CN");
      expect(localStorage.getItem("neha.locale")).toBe("zh-CN");
      expect(sent).toEqual([]);

      flush(() => applyDesktopLocale(null, "en-US"));
      expect(locale()).toBe("en-US");
      expect(localePreference()).toBe("system");
      expect(systemLocale()).toBe("en-US");
      expect(localStorage.getItem("neha.locale")).toBeNull();
      expect(sent).toEqual([]);
    } finally {
      restore();
    }
  });

  it("does not push a stale stored language to a shell that reads preferences", async () => {
    localStorage.setItem("neha.locale", "zh-CN");
    const sent: SentLocale[] = [];
    const restore = installBridge({
      setLocale: (value: string | null, options?: { initial?: boolean }) => {
        sent.push([value, options]);
      },
      getPreferences: async () => null,
    });
    try {
      vi.resetModules();
      const fresh = await import("./i18n");
      // The module still opens on the stored value (boot.js and this module
      // agree before hydration), but the shell is the authority and is not
      // overwritten by another origin's stale save.
      expect(fresh.locale()).toBe("zh-CN");
      expect(fresh.localePreference()).toBe("zh-CN");
      expect(sent).toEqual([]);
    } finally {
      restore();
    }
  });

  it("tells an older shell the stored language once", async () => {
    localStorage.setItem("neha.locale", "zh-CN");
    const sent: SentLocale[] = [];
    const restore = installBridge({
      setLocale: (value: string | null, options?: { initial?: boolean }) => {
        sent.push([value, options]);
      },
    });
    try {
      vi.resetModules();
      await import("./i18n");
      // A shell from before getPreferences can only learn the language this
      // origin already stored, and only as the non-authoritative initial hint.
      expect(sent).toEqual([["zh-CN", { initial: true }]]);
    } finally {
      restore();
    }
  });
});
