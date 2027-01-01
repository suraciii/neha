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
  flush(() => {
    setLocale("en-US");
    applyDesktopLocale(null, "en-US");
  });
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
      "CPU",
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
      "Bearer",
      "Webhook",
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
      "m",
      "s",
      "px",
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
    expect(copy).not.toMatch(/接管/);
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
  });

  it("uses member language throughout Bot sharing", () => {
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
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
      if (key !== "plugin.keywords.coding") expect(value, key).not.toContain("助手");
    }
  });

  it("keeps 定时任务 out of Automation copy and keeps 定时 for scheduled times", () => {
    const chinese = catalogs["zh-CN"] as Record<string, string>;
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
    expect(chinese["bot.automation.skip.stale"]).toContain("原定时间");
    expect(chinese["automations.spacePausedPersonal"]).not.toContain("Space");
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
    // The next-message preference note names the small Model allowance it
    // spends; the ratified product copy uses 额度 for that allowance.
    const modelAllowanceKeys = new Set(["settings.preferences.nextPrompt.note"]);
    expect(chinese["settings.preferences.nextPrompt.note"]).toBe(
      "回复完成后在输入框给出轻量下一步建议，会消耗少量模型额度。",
    );
    expect(chinese["settings.approvals.source.space"]).toBe("当前默认");
    expect(english["settings.approvals.source.space"]).toBe("Current default");
    // The Group is 群组; 群聊 is only how a messaging channel names the outside
    // group chats it ignores.
    const outsideGroupChatKeys = new Set(["settings.channels.telegram.pair.instructions"]);
    for (const key of outsideGroupChatKeys) expect(english[key], key).toContain("Group chats");
    // The computer-use approval contract ratified this exact reassurance. It
    // describes not taking over input, not the retired Control request label.
    const appAccessIntroKeys = new Set(["approval.appAccess.intro.background"]);
    for (const [key, value] of Object.entries(chinese)) {
      if (!diskSpaceKeys.has(key)) {
        expect(value, key).not.toContain("空间");
      }
      if (!outsideGroupChatKeys.has(key)) expect(value, key).not.toContain("群聊");
      // Background work stays 后台处理 in the client; the internal term and
      // the retired variants never reach a reader.
      expect(value, key).not.toMatch(/子智能体|子任务|子代理|运维|候选名单/);
      // Take control / Control request uses 控制 rather than the retired 接管 wording.
      if (!appAccessIntroKeys.has(key)) expect(value, key).not.toContain("接管");
      // External coding agents are 智能体 rather than 该代理 (which collides with HTTP 代理).
      expect(value, key).not.toContain("该代理");
      // Guard retired Chinese translations so splits cannot creep back in.
      const guarded = modelAllowanceKeys.has(key) ? value.replaceAll("额度", "") : value;
      expect(guarded, key).not.toMatch(
        /主电脑|本机 MCP|本机命令型|远程 Space|Space 电脑|Space 上限|云端托管算力|云端容器|例外规则|每次都问我|可自动通过|工具权限|讨论串|成果库|接力|单聊|单人对话|关闭通知|动态码|极轻|极深|推理等级|思考强度|思考参数|自动任务|拥有者|机主|账户|并行会话|工具与权限|轻度|深度|超高|极高|总是允许|额度|语音通话|听写|添加例外|移除例外|添加用户|提及用户|单人看板|允许规则|云端托管|跨 Space 云端|部署云端|MCP 服务(?![器端])/,
      );
    }
    // The approved private-chat width copy (私聊宽度 / Chat width) is a narrow
    // exception to the general avoid-list, alongside the Telegram pairing
    // strings. Keep this list to those keys rather than widening the term.
    const privateChatKeys = new Set([
      "settings.channels.telegram.pair.instructions",
      "settings.channels.telegram.pair.waiting",
      "settings.channels.telegram.steps",
      "settings.preferences.chatWidthScope",
      "settings.preferences.chatWidthNoPreview",
    ]);
    for (const key of privateChatKeys) {
      expect(english[key], key).toMatch(/\bprivate chats?\b/i);
    }
    for (const [key, value] of Object.entries(english)) {
      expect(withoutData(value), key).not.toMatch(/\bsubagents?\b/i);
      if (!privateChatKeys.has(key)) {
        expect(value, key).not.toMatch(/\bprivate chats?\b/i);
      }
      expect(value, key).not.toMatch(
        /\b(?:take ?overs?|Space Computers?|Personal Computers?|local MCP|local command MCP|remote Spaces?|Max Spaces|Exception rules|Always ask me|Can be auto-approved|Tool permissions|Hosted container|Back to topic|Copy invite link)\b/i,
      );
      // Case-sensitive so "automatic Task claiming" on the Board stays valid.
      expect(withoutData(value), key).not.toMatch(/\bAutomatic tasks?\b/);
      expect(withoutData(value), key).not.toMatch(
        /\b(?:Space Providers?|Supports reasoning|Default reasoning)\b/i,
      );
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

  it("names Auto review 自动审核 without retired approval terminology in Chinese", () => {
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    for (const [key, value] of Object.entries(chinese)) {
      expect(value, key).not.toContain("自动审批");
      expect(value, key).not.toContain("审批模型");
      expect(value, key).not.toMatch(/\bReview\b/);
      if (
        key.startsWith("settings.approvals.") ||
        key.startsWith("chat.approval.") ||
        key.startsWith("approval.")
      ) {
        expect(value, key).not.toMatch(/Space\s*模型/);
        if (key.startsWith("settings.approvals.")) {
          expect(value, key).not.toContain("Space");
        }
        expect(value, key).not.toMatch(/[!！]/);
      }
    }
  });

  it("uses one thinking-level vocabulary and never exposes xhigh", () => {
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    const retiredKeys = [
      "bot.model.thinking.short.off",
      "bot.model.thinking.short.minimal",
      "bot.model.thinking.short.low",
      "bot.model.thinking.short.medium",
      "bot.model.thinking.short.high",
      "bot.model.thinking.short.max",
      "bot.model.thinking.off",
      "model.field.thinking",
      "settings.models.thinking.off",
    ];
    for (const catalog of [english, chinese]) {
      for (const key of retiredKeys) {
        expect(key in catalog, key).toBe(false);
      }
      for (const [key, value] of Object.entries(catalog)) {
        expect(value, key).not.toMatch(/\bxhigh\b/i);
      }
    }
    const copy: Record<string, [string, string]> = {
      "bot.model.thinking.supported": ["支持思考等级", "Supports thinking levels"],
      "settings.models.preview.thinking": ["思考等级：{levels}", "Thinking levels: {levels}"],
      "settings.models.preview.noThinking": ["不支持思考", "No thinking"],
      "settings.providers.thinking": ["默认思考等级", "Default thinking level"],
      "settings.providers.thinking.default": ["跟随默认（中）", "Follow default (Medium)"],
      "settings.providers.thinking.hint": [
        "不选择等级时，Space 默认以「中」运行。",
        "When no level is chosen, the Space runs at Medium.",
      ],
      "runDetails.thinkingLevel": ["思考等级：{level}", "Thinking level: {level}"],
      "runDetails.reasoning": ["推理过程", "Reasoning"],
    };
    for (const [key, [zh, en]] of Object.entries(copy)) {
      expect(chinese[key], key).toBe(zh);
      expect(english[key], key).toBe(en);
    }
  });

  it("names voice input and voice conversation consistently", () => {
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    const copy: Record<string, [string, string]> = {
      "companion.bar.voiceCall": ["语音对话", "Voice call"],
      "companion.bar.voiceEnded": [
        "语音对话已结束，可重新开始或打开 Neha。",
        "The voice call ended. Start again or open Neha.",
      ],
      "chatActions.dictation.start": ["语音输入", "Dictate · Voice input"],
      "chatActions.dictation.restore": ["还原原文", "Restore original"],
      "settings.voice.dictation": ["语音输入", "Dictation"],
      "settings.providers.role.transcribe": ["语音输入", "Dictation"],
    };
    for (const [key, [zh, en]] of Object.entries(copy)) {
      expect(chinese[key], key).toBe(zh);
      expect(english[key], key).toBe(en);
    }
    for (const key of [
      "companion.bar.voiceCall",
      "companion.bar.voiceEnded",
      "chatActions.dictation.start",
      "settings.voice.dictation",
    ]) {
      expect(chinese[key], key).toMatch(/语音对话|语音输入/);
      expect(chinese[key], key).not.toContain("语音通话");
      expect(chinese[key], key).not.toContain("听写");
    }
  });

  it("names the Always allow action consistently in approval copy", () => {
    for (const catalog of Object.values(catalogs)) {
      const alwaysAllow = catalog["chat.approval.alwaysAllow"];
      expect(alwaysAllow).toBeTruthy();
      expect(catalog["approval.scope"]).toContain(alwaysAllow);
      expect(catalog["settings.approvals.tools.hint"]).toContain(alwaysAllow);
      expect(catalog["settings.approvals.tools.empty"]).toContain(alwaysAllow);
    }
  });

  it("uses the approval permissions copy in both locales", () => {
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    const copy: Record<string, [string, string]> = {
      "settings.approvals.computers.relation.standard": [
        "本地和 SSH 电脑会按下面各自的设置决定是否先问你。",
        "Each local and SSH computer uses its setting below to decide whether to ask you first.",
      ],
      "settings.approvals.computers.relation.auto": [
        "设为「每次询问」的电脑会先由审核模型把关；「首次确认」后或设为「直接执行」的电脑在常规任务中直接运行。",
        "For “Ask every time”, the review model checks first. Approved “Ask once” Bots and “Run directly” computers run routine tasks without asking.",
      ],
      "settings.approvals.computers.relation.neverAsk": [
        "你自己的日常对话和定时日程会跳过本地电脑的常规确认，仅保留高风险操作和 SSH 确认。",
        "In your own chats and clean schedules, local computers skip routine prompts; high-risk actions and SSH still ask.",
      ],
      "settings.approvals.neverAsk.hint": [
        "在你自己的聊天、个人看板和定时日程里尽量不打扰，只保留高风险与明确设定的确认。",
        "Skip routine prompts in your own chats, personal boards, and clean schedules. High-risk actions and explicit rules still ask.",
      ],
      "settings.approvals.computers.policy.askFirst.hint": [
        "每个 Bot 首次使用这台电脑时先问你一次，同意后该 Bot 在你的对话和定时日程中直接运行。",
        "Asks once per Bot; once approved, that Bot runs directly in your chats and clean schedules.",
      ],
      "settings.approvals.computers.policy.allow.hint": [
        "你的所有 Bot 在你的聊天、个人群组、看板及定时日程中直接执行，无需再做首次确认；开启自动审核时，读过外部内容后的变更仍会交由模型判断。",
        "Runs all your Bots directly in your Chats, solo Groups or Boards, and clean schedules without asking per Bot; Auto review still checks changes after external content.",
      ],
      "settings.approvals.tools.count": [
        "已保存 {count} 项权限与规则。",
        "{count} permissions and rules saved.",
      ],
      "settings.approvals.tools.countOne": [
        "已保存 1 项权限与规则。",
        "1 permission or rule saved.",
      ],
      "settings.approvals.rules.removeAskHint": [
        "移除后，{bot} 再次执行这项操作时可能不再先向你确认。",
        "After removing, {bot} may do this without asking you first.",
      ],
      "settings.approvals.rules.removeHint": [
        "移除后，{bot} 再次执行这项操作时会重新向你确认。",
        "After removing, {bot} will ask you again next time it tries this.",
      ],
      "settings.approvals.rules.removeLabel": [
        "移除 {bot} 的权限：{operation}",
        "Remove permission for {bot}: {operation}",
      ],
      "settings.approvals.rules.unpaired": [
        "这台电脑已取消配对，这条规则暂不生效",
        "This computer is no longer paired, so this rule doesn’t apply right now",
      ],
      "settings.approvals.rules.revoked": [
        "这台电脑的授权已撤销，这条规则暂不生效",
        "Access to this computer was revoked, so this rule doesn’t apply right now",
      ],
      "settings.approvals.tools.preview.shell.prefix.ask": [
        "{bot} 在 {computer} 上运行以「{prefix}」开头的命令时，先问我。",
        "Ask me before {bot} runs a command starting with “{prefix}” on {computer}.",
      ],
      "settings.approvals.tools.preview.write.any.ask": [
        "{bot} 在 {computer} 上写入任意文件时，先问我。",
        "Ask me before {bot} writes any file on {computer}.",
      ],
      "settings.approvals.tools.preview.list.prefix.allow": [
        "允许 {bot} 在 {computer} 上列出路径以「{prefix}」开头的目录中的文件。",
        "Allow {bot} to list files in a folder with a path starting with “{prefix}” on {computer}.",
      ],
      "settings.approvals.tools.duplicate": ["这条规则已经存在。", "This rule already exists."],
      "settings.approvals.tools.discardTitle": ["放弃这条规则？", "Discard this rule?"],
    };
    for (const [key, [zh, en]] of Object.entries(copy)) {
      expect(chinese[key], key).toBe(zh);
      expect(english[key], key).toBe(en);
    }
  });

  it("keeps all sixteen rule preview sentences complete in both locales", () => {
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    for (const action of ["shell", "read", "write", "list"]) {
      for (const scope of ["prefix", "any"]) {
        for (const effect of ["ask", "allow"]) {
          const key = `settings.approvals.tools.preview.${action}.${scope}.${effect}`;
          for (const catalog of [english, chinese]) {
            expect(catalog[key], key).toContain("{bot}");
            expect(catalog[key], key).toContain("{computer}");
            if (scope === "prefix") expect(catalog[key], key).toContain("{prefix}");
            else expect(catalog[key], key).not.toContain("{prefix}");
          }
          expect(chinese[key], key).not.toMatch(/[!！]/);
        }
      }
    }
  });

  it("uses honest Auto review failure and rule-source copy in both locales", () => {
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    const copy: Record<string, [string, string]> = {
      "chat.approval.reviewFailed": [
        "自动审核未能完成，需要你确认这一步。",
        "Auto review couldn't finish, so this step needs your confirmation.",
      ],
      "chat.approval.reason.scriptAsk": [
        "这个技能要求每次运行前先确认。",
        "This skill asks for confirmation before running.",
      ],
      "chat.approval.reason.localAskEveryNamed": [
        "{computer} 设为每次操作前先确认。",
        "{computer} is set to ask before every action.",
      ],
      "chat.approval.reason.localAskEvery": [
        "这台本地电脑设为每次操作前先确认。",
        "This Local Computer is set to ask before every action.",
      ],
      "chat.approval.reason.generic": [
        "这个操作需要你确认后才会继续。",
        "This action needs your confirmation before continuing.",
      ],
      "settings.approvals.tools.add": ["添加文件或命令规则", "Add file or command rule"],
    };
    for (const [key, [zh, en]] of Object.entries(copy)) {
      expect(chinese[key], key).toBe(zh);
      expect(english[key], key).toBe(en);
    }
  });

  it("names the plugin screens' object a plugin in both locales", () => {
    // CONTEXT.md retires "package": the reader browses and installs plugins,
    // and an index or an archive is a plugin's. Chinese keeps 包 for other
    // words (包括, 面包), so its gate covers the plugin screens' keys only.
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    for (const [key, value] of Object.entries(chinese)) {
      if (/^(?:browse|plugin|plugins)\./.test(key)) expect(value, key).not.toContain("包");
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
