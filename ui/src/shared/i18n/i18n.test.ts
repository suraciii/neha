import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  applyDesktopLocale,
  applyRequestedLocale,
  catalogs,
  detectBrowserLocale,
  locale,
  localePreference,
  setLocale,
  setLocalePreference,
  systemLocale,
  t,
  toggleLocale,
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
      "Cookie",
      "HTML",
      "HTTP",
      "HTTPS",
      "ID",
      "IMAP",
      "IP",
      "JSON",
      "MCP",
      "Markdown",
      "OAuth",
      // A printout's file format, beside HTML.
      "PDF",
      "Passkey",
      "Passkeys",
      "QR",
      "SMTP",
      "SSH",
      "TLS",
      "Token",
      "Tokens",
      "UI",
      "URL",
      "URLs",
      "VNC",
      "Web",
      // Platform and integration names, and example names in copy.
      "Android",
      "Cloudflare",
      "Caddy",
      "DNS",
      "Docker",
      "dsh",
      "English",
      "Fastmail",
      "Funnel",
      "Gmail",
      "Grace",
      "Linux",
      "Linear",
      "macOS",
      "Notion",
      "pi",
      "relay",
      "Sentry",
      "Tailnet",
      "Tailscale",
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
      "USD",
      "UTC",
    ]);
    const englishOnlyKeys = new Set([
      "bot.folders.placeholder",
      "computer.permission.atspi",
      "desktop.update.version",
      "device.entry.placeholder",
      "console.admin.accounts.id",
      "console.admin.spaces.id",
      "runDetails.duration.hours",
      "runDetails.duration.minutes",
      "settings.account.phone.manualPlaceholder",
      "settings.computers.add.placeholder",
      "settings.providers.addModel.placeholder",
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

  it("keeps each approval mode's one-sentence description in both languages", () => {
    const english = catalogs["en-US"] as Record<string, string>;
    const chinese = catalogs["zh-CN"] as Record<string, string>;
    expect(english["settings.approvals.standard.hint"]).toBe(
      "Sandbox, reads, and allowed personal computers run directly; external writes and risky actions ask.",
    );
    expect(english["settings.approvals.neverAsk.hint"]).toBe(
      "Skip routine prompts on your own computers and tools in private Chats and solo Groups or Boards; explicit rules and high-risk boundaries still ask.",
    );
    expect(english["settings.approvals.auto.hint"]).toBe(
      "A review model checks routine writes and changes after reading external content, asking you when uncertain.",
    );
    expect(english["settings.approvals.computers.policy.allow"]).toBe(
      "All Bots run directly in your private Chats and solo Groups or Boards.",
    );
    expect(english["settings.computers.policy.allow.hint"]).toBe(
      "Runs your actions directly in private Chats and solo Groups or Boards; Auto review still checks changes after reading external content.",
    );
    expect(chinese["settings.approvals.standard.hint"]).toBe(
      "沙盒、只读与已允许的个人电脑自动放行，外部写入与高风险操作先询问。",
    );
    expect(chinese["settings.approvals.neverAsk.hint"]).toBe(
      "私聊和个人群组跳过本机与常规确认，显式规则和高风险边界仍询问。",
    );
    expect(chinese["settings.approvals.auto.hint"]).toBe(
      "由模型判断常规写入与读过外部内容后的变更，不确定时再交给你确认。",
    );
    expect(chinese["settings.approvals.computers.policy.allow"]).toBe(
      "在你的私聊和个人群组中，所有 Bot 直接执行。",
    );
    expect(chinese["settings.computers.policy.allow.hint"]).toBe(
      "在你的私聊和个人群组中直接执行；开启自动审批时，读过外部内容后的变更仍会交由模型判断。",
    );
    expect(english["settings.approvals.source.config"]).toBe("Deployment config");
    expect(chinese["settings.approvals.source.config"]).toBe("部署配置");
  });

  it("keeps implementation copy out of the client", () => {
    expect(t("auth.fine")).not.toContain("HttpOnly");
    expect(t("auth.password.hint")).not.toContain("byte");
    flush(() => setLocale("zh-CN"));
    expect(t("auth.fine")).not.toContain("HttpOnly");
    expect(t("boards.error.personalModel")).toContain("个人模型");
    expect(t("boards.tab.canvas")).toBe("画布");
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
    expect(chinese["settings.channels.target.following"]).toBe("当前对话对象：主 Bot · {name}");
    expect(chinese["chat.subagent.label"]).toBe("子任务");
    expect(chinese["bot.tabs"]).toBe("Bot 详情");
    expect(chinese["workspace.failed.title"]).toBe("没读到 Space 的内容");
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
    expect(chinese["chat.onboarding.contactAdmin"]).toBe("请联系 Space 管理员配置共享模型。");
    expect(chinese["chat.onboarding.personalDisabledNoSpace"]).toBe(
      "当前 Space 已停用个人模型，且还没有可用的 Space 模型。",
    );
    expect(english["chat.onboarding.personalDisabledNoSpace"]).toBe(
      "This Space turned off Personal Models, and no Space Model is available yet.",
    );
    expect(chinese["bot.model.personalDisabled.hint"]).toBe(
      "当前 Space 已停用个人模型，请选择其他模型继续工作。",
    );
    expect(chinese["bot.model.personalDisabled.empty"]).toBe("当前 Space 已停用个人模型。");
    expect(chinese["bot.model.empty.member"]).toContain("Space 管理员");
    expect(chinese["bot.model.empty.personal"]).toContain("Space 管理员");
    expect(chinese["bot.model.default"]).toBe("Space 默认");
    expect(chinese["bot.model.follow"]).toBe("跟随 Space 默认模型");
    expect(chinese["roster.new.blocked.admin"]).toBe("需先配置 Space 默认模型");
    expect(chinese["roster.new.blocked.member"]).toContain("Space 管理员");
    expect(chinese["bots.new.personalModel"]).toContain("Space 未设默认模型");
  });

  it("remembers the chosen locale", () => {
    flush(() => setLocale("zh-CN"));
    expect(localStorage.getItem("neha.locale")).toBe("zh-CN");
    flush(() => setLocale("en-US"));
    expect(localStorage.getItem("neha.locale")).toBe("en-US");
  });

  it("toggles the document language", () => {
    flush(() => setLocale("en-US"));
    expect(document.documentElement.lang).toBe("en-US");
    flush(() => toggleLocale());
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
