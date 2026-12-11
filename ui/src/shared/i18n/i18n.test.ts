import { readFileSync } from "node:fs";
import { resolve } from "node:path";

import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import { catalogs, locale, setLocale, t, toggleLocale } from "./i18n";

function placeholders(value: string): string[] {
  return [...value.matchAll(/\{(\w+)\}/g)]
    .map((match) => match[1])
    .filter((name): name is string => name !== undefined)
    .sort();
}

afterEach(() => {
  flush(() => setLocale("en-US"));
  localStorage.clear();
});

describe("i18n", () => {
  it("translates product copy", () => {
    expect(t("auth.headline")).toBe("Put work in the hands of a team you can see.");
    expect(t("bots.new")).toBe("New Bot");
    // A new Bot works on a Computer of its own unless one is chosen.
    expect(t("bots.new.computer")).toBe("Computer");
    expect(t("bots.new.computer.offline")).toContain("offline Computer");
    expect(t("bots.new.noProvider")).toContain("Provider");
    // A compaction marks where the summary starts, without showing it.
    expect(t("chat.compacted")).toBe("Earlier Messages were compacted");
    flush(() => setLocale("zh-CN"));
    expect(t("auth.headline")).toBe("把工作交给一支你看得见的团队。");
    expect(t("chat.compacted")).toBe("更早的消息已压缩");
  });

  it("interpolates names", () => {
    expect(t("chat.aria", { name: "Quill" })).toBe("Chat with Quill");
    flush(() => setLocale("zh-CN"));
    expect(t("chat.aria", { name: "Quill" })).toBe("与 Quill 的聊天");
  });

  it("describes the Local Computer's allowlist reads", () => {
    // Granted mode does not read the whole machine: the copy names the
    // Workspace, grants, toolchain, and system runtime, and says the home is
    // unreadable.
    expect(t("desktop.localComputer.text")).toContain("only its own Workspace directory");
    expect(t("desktop.localComputer.text")).not.toContain("account can read");
    flush(() => setLocale("zh-CN"));
    const copy = t("desktop.localComputer.text");
    expect(copy).toContain("只能读取");
    expect(copy).toContain("用户主目录");
    expect(copy).not.toContain("账号可读");
  });

  it("uses Chinese product terms and spacing", () => {
    flush(() => setLocale("zh-CN"));
    expect(t("chat.localComputer")).toBe("本地计算机");
    expect(t("chat.hostedComputer")).toBe("托管计算机");
    expect(t("chat.new.title", { name: "Nova" })).toBe("和 Nova 打个招呼。");
    expect(t("chat.aria", { name: "Nova" })).toBe("与 Nova 的聊天");
    // The action that makes a Bot, in the User's words.
    expect(t("bots.new")).toBe("新建 Bot");
    expect(t("bots.new.computer")).toBe("计算机");
    expect(t("bots.new.computer.offline")).toContain("离线");
    expect(t("bots.new.noProvider")).toContain("模型提供商");
    // A Bot's memory copy names the chat and keeps the Bot product term.
    expect(t("bot.memory.empty")).toBe("在聊天里让 Bot 记住一些事情。");
    expect(t("bot.memory.scope.owner")).toBe("所有者");
  });

  it("uses the agreed Chinese product vocabulary", () => {
    flush(() => setLocale("zh-CN"));
    expect(t("settings.providers.vendor")).toBe("模型提供商");
    expect(t("settings.section.models")).toBe("模型");
    expect(t("settings.catalog.title")).toBe("模型目录");
    expect(t("setup.provider.custom")).toBe("自定义 API");
    expect(t("setup.apiKey")).toBe("API 密钥");
    expect(t("setup.baseUrl")).toBe("基础 URL");
    expect(t("settings.providers.protocol")).toBe("API 协议");
    expect(t("setup.contextLimit")).toBe("上下文窗口（Token）");
    expect(t("setup.maxOutput")).toBe("最大输出（Token）");
    expect(t("bot.model.thinking")).toBe("推理等级");
    expect(t("settings.account.passkeys")).toBe("通行密钥");
    expect(t("settings.section.vault")).toBe("凭证库");
    expect(t("bots.new.computer")).toBe("计算机");
    expect(t("bot.standing.title")).toBe("自动化");
    expect(t("search.kind.group")).toBe("群组");
    expect(t("chat.title")).toBe("聊天");
    expect(t("bot.activity.section.run")).toBe("运行");
    expect(t("settings.computers.create.action")).toBe("创建托管计算机");
    expect(t("settings.account.sessions")).toBe("会话");
    expect(t("group.new.title")).toBe("新建群组");
    expect(t("group.new.create")).toBe("创建群组");
    expect(t("bot.primary.label")).toBe("常用 Bot");
    expect(t("roster.primary.set")).toBe("设为常用 Bot");
    expect(t("bot.primary.set")).toBe("设为常用 Bot");
    expect(t("roster.primary.error")).toBe("无法更改常用 Bot。");
    expect(t("bot.manage.label")).toBe("管理你的 Bot 与群组");
    expect(t("settings.people.firstBot")).toBe("首个 Bot");
    expect(t("bot.computer.hostedNote")).toContain("沙箱");
    expect(t("bot.computer.hostedNote")).toContain("Workspace");
    expect(t("integrations.bots")).toBe("Bot");
    expect(t("skills.bots")).toBe("Bot");
    expect(t("chat.approval.reason.spaceManagement")).toBe("这个动作会管理你的 Bot 与群组。");
    expect(t("settings.vault.bots.all")).toBe("Bot：全部");
    expect(t("settings.vault.bots.chosen", { names: "Nova" })).toBe("Bot：Nova");
    expect(t("settings.vault.field.bots")).toBe("Bot");
  });

  it("names high-risk Settings confirmations and their consequences", () => {
    expect(t("settings.account.signOut.everywhere.hint")).toBe(
      "This signs out every client in every Space, including this one.",
    );
    expect(t("settings.account.passkeys.remove.confirm")).toBe("Remove passkey?");
    expect(t("settings.account.passkeys.remove.hint", { count: 2 })).toBe(
      "Active sessions that will end: 2. Your password still works.",
    );
    expect(t("settings.account.passkeys.remove.currentHint", { count: 1 })).toBe(
      "Active sessions that will end: 1. This includes the current session, so this device signs out immediately. Your password still works.",
    );
    expect(t("settings.account.passkeys.remove.hint.none")).toBe(
      "This ends the sessions that signed in with this passkey, which may include this device. Your password still works.",
    );
    expect(t("settings.account.passkeys.remove.currentHint.unknown")).toBe(
      "This includes the current session, so this device signs out immediately. Your password still works.",
    );
    expect(t("settings.people.transfer.hint", { name: "Nova" })).toBe(
      "This makes Nova the Space Owner. You become an Admin and keep access.",
    );
    expect(t("settings.people.revoke.hint")).toBe(
      "This cancels the invitation. The link no longer admits anyone.",
    );
    expect(t("settings.members.authenticator.reset.hint", { name: "Nova" })).toBe(
      "This removes Nova's Authenticator. They can add one again from Account.",
    );
    expect(t("settings.computers.reset.confirm", { name: "Build" })).toBe("Reset Build?");
    expect(t("settings.computers.reset.hint")).toBe(
      "This clears every Bot's directory in this Computer's Workspace. Each Bot keeps its memory and Chats.",
    );
    expect(t("settings.computers.desktop.stop.confirm", { name: "Build" })).toBe("Stop Build?");
    expect(t("settings.computers.desktop.stop.hint")).toBe(
      "Stops this Hosted Computer only when no run is active and no one is viewing its screen. Its files and Workspace stay saved.",
    );
    expect(t("settings.computers.admin.stop.hint")).toBe(
      "This stops the Hosted Computer and its running work. Its files and Workspace stay saved.",
    );
    expect(t("settings.vault.remove.confirm")).toBe("Remove entry?");
    expect(t("settings.vault.remove.hint")).toBe(
      "This removes the entry and its saved value. Bots can no longer use it.",
    );

    flush(() => setLocale("zh-CN"));
    expect(t("settings.account.signOut.everywhere.hint")).toBe(
      "这会结束所有 Space 中所有客户端的会话，包括当前客户端。",
    );
    expect(t("settings.account.passkeys.remove.confirm")).toBe("移除通行密钥？");
    expect(t("settings.account.passkeys.remove.hint", { count: 2 })).toBe(
      "将结束 2 个使用中的会话。你仍然可以用密码登录。",
    );
    expect(t("settings.account.passkeys.remove.currentHint", { count: 1 })).toBe(
      "将结束 1 个使用中的会话，其中包括当前会话，这台设备会立即退出登录。你仍然可以用密码登录。",
    );
    expect(t("settings.account.passkeys.remove.hint.none")).toBe(
      "这会结束用此通行密钥登录的会话，其中可能包括当前设备。你仍然可以用密码登录。",
    );
    expect(t("settings.account.passkeys.remove.currentHint.unknown")).toBe(
      "其中包括当前会话，这台设备会立即退出登录。你仍然可以用密码登录。",
    );
    expect(t("settings.people.transfer.hint", { name: "Nova" })).toBe(
      "这会让 Nova 成为 Space 所有者。你会成为管理员，并保留访问权限。",
    );
    expect(t("settings.people.revoke.hint")).toBe("这会撤销邀请。此链接将不能再让任何人加入。");
    expect(t("settings.members.authenticator.reset.hint", { name: "Nova" })).toBe(
      "这会移除 Nova 的验证器。他们可以在账号中重新添加。",
    );
    expect(t("settings.computers.reset.confirm", { name: "Build" })).toBe("重置 Build？");
    expect(t("settings.computers.reset.hint")).toBe(
      "这会清空这个计算机的 Workspace 中所有 Bot 的目录。每个 Bot 的记忆和聊天会保留。",
    );
    expect(t("settings.computers.desktop.stop.confirm", { name: "Build" })).toBe("停止 Build？");
    expect(t("settings.computers.desktop.stop.hint")).toBe(
      "托管计算机没有运行中的任务且无人观看屏幕时才能停止。文件和 Workspace 会保留。",
    );
    expect(t("settings.computers.admin.stop.hint")).toBe(
      "这会停止托管计算机及其正在运行的工作。文件和 Workspace 会保留。",
    );
    expect(t("settings.vault.remove.confirm")).toBe("移除条目？");
    expect(t("settings.vault.remove.hint")).toBe("这会移除条目及其保存的值。Bot 将无法再使用它。");
  });

  it("names optional Passkey labels and their active sessions", () => {
    expect(t("settings.account.passkeys.nameLabel")).toBe("Passkey name (optional)");
    expect(t("settings.account.passkeys.namePlaceholder")).toBe("e.g. Security key");
    expect(t("settings.account.passkeys.name.invalid")).toBe(
      "Use 64 characters or fewer, without control characters or bidirectional controls.",
    );
    expect(t("settings.account.passkeys.rename")).toBe("Rename");
    expect(t("settings.account.passkeys.rename.aria", { name: "Security key" })).toBe(
      "Rename Security key",
    );
    expect(t("settings.account.passkeys.rename.save")).toBe("Save name");
    expect(t("settings.account.passkeys.currentSession")).toBe("Current session");
    expect(t("settings.account.passkeys.sessionCount", { count: 2 })).toBe("2 active sessions");
    expect(t("settings.account.passkeys.sessionCount.one", { count: 1 })).toBe("1 active session");
    expect(t("settings.account.passkeys.rename.done")).toBe("Passkey renamed");
    expect(t("settings.account.passkeys.rename.failed")).toBe("The passkey could not be renamed.");

    flush(() => setLocale("zh-CN"));
    expect(t("settings.account.passkeys.nameLabel")).toBe("通行密钥名称（可选）");
    expect(t("settings.account.passkeys.namePlaceholder")).toBe("例如 安全密钥");
    expect(t("settings.account.passkeys.name.invalid")).toBe(
      "名称最多 64 个字符，且不能有控制字符或排版控制符。",
    );
    expect(t("settings.account.passkeys.rename")).toBe("重命名");
    expect(t("settings.account.passkeys.rename.aria", { name: "Security key" })).toBe(
      "重命名 Security key",
    );
    expect(t("settings.account.passkeys.rename.save")).toBe("保存名称");
    expect(t("settings.account.passkeys.currentSession")).toBe("当前会话");
    expect(t("settings.account.passkeys.sessionCount", { count: 2 })).toBe("2 个使用中的会话");
    expect(t("settings.account.passkeys.sessionCount.one", { count: 1 })).toBe("1 个使用中的会话");
    expect(t("settings.account.passkeys.rename.done")).toBe("通行密钥已重命名");
    expect(t("settings.account.passkeys.rename.failed")).toBe("无法重命名通行密钥。");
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
      "Canvas",
      "Workspace",
      "Workspaces",
      "Operator",
      "Subagent",
      "Subagents",
      "Shell",
      "shell",
      "Stable",
      "Beta",
      // Protocols, formats, and machine data.
      "API",
      "AT-SPI",
      "CLI",
      "HTML",
      "HTTP",
      "HTTPS",
      "ID",
      "IP",
      "JSON",
      "MCP",
      "Markdown",
      "OAuth",
      "Passkey",
      "Passkeys",
      "QR",
      "SSH",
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
      "Docker",
      "English",
      "Fastmail",
      "Funnel",
      "Gmail",
      "Grace",
      "Linux",
      "Linear",
      "macOS",
      "Notion",
      "Sentry",
      "Tailnet",
      "Tailscale",
      "Windows",
      "iOS",
      // Keys, units, and label ranges.
      "Enter",
      "Shift",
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
      "host.admin.accounts.id",
      "host.admin.spaces.id",
      "runDetails.duration.hours",
      "runDetails.duration.minutes",
      "settings.account.phone.manualPlaceholder",
      "settings.computers.add.placeholder",
      "settings.providers.addModel.placeholder",
      "spaces.add.placeholder",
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

  it("names the desktop shell update with its Neha version in both locales", () => {
    expect(t("desktop.update.version", { version: "0.2.1" })).toBe("Neha v0.2.1");
    expect(t("desktop.update.ready", { version: "0.2.1" })).toBe("Neha v0.2.1 is ready");
    expect(t("desktop.update.downloading", { version: "0.2.1", progress: 42 })).toBe(
      "Downloading v0.2.1 (42%)",
    );
    flush(() => setLocale("zh-CN"));
    expect(t("desktop.update.version", { version: "0.2.1" })).toBe("Neha v0.2.1");
    expect(t("desktop.update.ready", { version: "0.2.1" })).toBe("Neha v0.2.1 已就绪");
    expect(t("desktop.update.downloading", { version: "0.2.1", progress: 42 })).toBe(
      "正在下载 v0.2.1（42%）",
    );
  });

  it("names CommandSnippet copy results without embedding the command", () => {
    expect(t("settings.command.copy")).toBe("Copy command");
    expect(t("settings.command.copied")).toBe("Command copied");
    expect(t("settings.command.copyFailed")).toBe(
      "The command could not be copied. Select it and copy it yourself.",
    );
    expect(t("settings.devices.commandHint")).toBe(
      "Run this command in a terminal that is not signed in.",
    );
    expect(t("settings.devices.enter")).toBe("Enter a code");
    expect(t("settings.computers.pair.commandHint")).toBe(
      "Run this command on the Computer you want to add.",
    );
    expect(t("settings.computers.add.hint")).not.toMatch(/neha|`/i);
    expect(t("device.entry.haveNone")).toBe("No code yet?");
    expect(t("device.unavailable.sub", { command: "neha login --email" })).toBe(
      "On a hosted Space, run neha login --email on the terminal instead.",
    );

    flush(() => setLocale("zh-CN"));
    expect(t("settings.command.copy")).toBe("复制命令");
    expect(t("settings.command.copied")).toBe("命令已复制");
    expect(t("settings.command.copyFailed")).toBe("无法复制命令，请手动选择并复制。");
    expect(t("settings.devices.commandHint")).toBe("在未登录的终端运行此命令。");
    expect(t("settings.devices.enter")).toBe("输入登录码");
    expect(t("settings.computers.pair.commandHint")).toBe("在要添加的计算机上运行此命令。");
    expect(t("settings.computers.add.hint")).not.toMatch(/neha|`/i);
    expect(t("device.entry.haveNone")).toBe("还没有码？");
    expect(t("device.unavailable.sub", { command: "neha login --email" })).toBe(
      "在托管 Space 上，请在终端运行 neha login --email 登录。",
    );
  });

  it("names shared read recovery and row actions in both locales", () => {
    expect(t("settings.read.error")).toBe("This could not be read.");
    expect(t("common.retry")).toBe("Try again");
    expect(t("settings.people.empty")).toBe("No members yet.");
    expect(t("settings.invitations.empty")).toBe("No pending invitations.");
    expect(t("settings.people.invite.placeholder")).toBe("e.g. Grace");
    expect(t("settings.vault.write.readFailed")).toBe(
      "Your change was saved, but the list could not be refreshed.",
    );
    expect(t("settings.rowAction", { action: "Rename", name: "Work" })).toBe("Rename Work");

    flush(() => setLocale("zh-CN"));
    expect(t("settings.read.error")).toBe("无法读取此内容。");
    expect(t("common.retry")).toBe("重试");
    expect(t("settings.people.empty")).toBe("暂无成员。");
    expect(t("settings.invitations.empty")).toBe("暂无待处理的邀请。");
    expect(t("settings.people.invite.placeholder")).toBe("例如 Grace");
    expect(t("settings.vault.write.readFailed")).toBe("更改已保存，列表刷新失败。");
    expect(t("settings.rowAction", { action: "重命名", name: "Work" })).toBe("Work：重命名");
  });

  it("keeps the phone search placeholder short in both locales", () => {
    expect(t("search.placeholder")).toBe("Search");
    expect(t("search.title")).toBe("Search");
    expect(t("search.kind.message")).toBe("Messages");
    expect(t("search.kind.group")).toBe("Groups");
    flush(() => setLocale("zh-CN"));
    expect(t("search.placeholder")).toBe("搜索");
    expect(t("search.title")).toBe("搜索");
    expect(t("search.kind.bot")).toBe("Bot");
    expect(t("search.kind.group")).toBe("群组");
    expect(t("search.empty", { query: "预算" })).toBe("没有匹配“预算”的结果。");
  });

  it("names both Provider connection modes and the Default Model picker", () => {
    expect(t("settings.providers.empty.text")).toContain("catalog");
    expect(t("settings.providers.empty.text")).toContain("custom endpoint");
    expect(t("settings.models.default.search")).toBe("Search Models and Providers");
    expect(t("settings.models.default.empty", { query: "Quill" })).toBe(
      "No Model matches ‘Quill’.",
    );
    flush(() => setLocale("zh-CN"));
    expect(t("settings.providers.empty.text")).toContain("模型目录");
    expect(t("settings.providers.empty.text")).toContain("自定义 API 端点");
    expect(t("settings.models.default.search")).toBe("搜索模型和提供商");
    expect(t("settings.models.default.empty", { query: "Quill" })).toBe("没有匹配“Quill”的模型。");
  });

  it("names the Space's Members, Invitations, and the role each holds", () => {
    expect(t("settings.section.members")).toBe("Members");
    expect(t("settings.section.invitations")).toBe("Invitations");
    expect(t("settings.people.role.owner")).toBe("Owner");
    expect(t("settings.people.role.admin")).toBe("Admin");
    expect(t("settings.people.role.member")).toBe("Member");
    flush(() => setLocale("zh-CN"));
    expect(t("settings.section.members")).toBe("成员");
    expect(t("settings.section.invitations")).toBe("邀请");
    expect(t("settings.people.role.owner")).toBe("所有者");
    expect(t("settings.people.role.admin")).toBe("管理员");
    expect(t("settings.people.role.member")).toBe("成员");
    // The invitation copy says the link is one-time and admits a Member.
    expect(t("settings.people.invite.once")).toContain("一次");
    expect(t("settings.people.invite.member")).toContain("成员");
    expect(t("settings.invitations.hint")).toContain("邀请");
  });

  it("names the Preferences choices and their meaning", () => {
    expect(t("settings.section.preferences")).toBe("Preferences");
    expect(t("settings.appearance.system")).toBe("System");
    expect(t("settings.appearance.light")).toBe("Light");
    expect(t("settings.appearance.dark")).toBe("Dark");
    expect(t("settings.appearance.system.hint")).toBe(
      "Switch between light and dark with your device.",
    );
    expect(t("settings.runDetails.label")).toBe("Run details");
    expect(t("settings.runDetails.note")).toBe(
      "Show an entry in conversations to inspect a Bot's reasoning and tool calls.",
    );
    flush(() => setLocale("zh-CN"));
    expect(t("settings.section.preferences")).toBe("偏好设置");
    expect(t("settings.appearance.system")).toBe("跟随系统");
    expect(t("settings.appearance.light")).toBe("浅色");
    expect(t("settings.appearance.dark")).toBe("深色");
    expect(t("settings.appearance.system.hint")).toBe("随设备的浅色或深色外观切换。");
    expect(t("settings.runDetails.label")).toBe("运行详情");
    expect(t("settings.runDetails.note")).toBe(
      "在对话中显示入口，用于查看 Bot 的思考过程与工具调用。",
    );
  });

  it("names per-User notification scopes separately from the device switch", () => {
    expect(t("notify.bot.mute")).toBe("Mute notifications");
    expect(t("notify.group.unmute")).toBe("Unmute notifications");
    expect(t("notify.space.label")).toBe("Space notifications");
    expect(t("notify.device.on")).toBe("Notifications are on for this device.");
    expect(t("settings.section.notifications")).toBe("Notifications");
    expect(t("settings.notifications.active.text")).toContain("suppresses push notifications");
    expect(t("settings.notifications.active.text")).not.toContain("work content");
    flush(() => setLocale("zh-CN"));
    expect(t("notify.bot.mute")).toBe("静音通知");
    expect(t("notify.group.unmute")).toBe("取消通知静音");
    expect(t("notify.space.label")).toBe("Space 通知");
    expect(t("notify.device.on")).toBe("这台设备的通知已开启。");
    expect(t("settings.section.notifications")).toBe("通知");
    expect(t("settings.notifications.active.text")).toContain("不会为这个聊天或群组发送通知");
    expect(t("settings.notifications.active.text")).not.toContain("客户端只发送");
  });

  it("groups Settings under Personal and Space", () => {
    expect(t("settings.group.personal")).toBe("Personal");
    expect(t("settings.group.space")).toBe("Space");
    expect(t("settings.section.preferences")).toBe("Preferences");
    expect(t("settings.section.general")).toBe("General");
    expect(t("settings.section.computers")).toBe("Personal Computers");
    expect(t("settings.section.space-computers")).toBe("Space Computers");
    expect(catalogs["en-US"]).not.toHaveProperty("settings.group.team");
    expect(catalogs["en-US"]).not.toHaveProperty("settings.section.appearance");
    expect(catalogs["en-US"]).not.toHaveProperty("settings.section.sending");
    expect(catalogs["en-US"]).not.toHaveProperty("settings.section.catalog");
    expect(catalogs["en-US"]).not.toHaveProperty("settings.section.devices");
    expect(catalogs["en-US"]).not.toHaveProperty("settings.section.my-computers");
    flush(() => setLocale("zh-CN"));
    expect(t("settings.group.personal")).toBe("个人");
    expect(t("settings.group.space")).toBe("Space");
    expect(t("settings.section.general")).toBe("常规");
    expect(t("settings.section.computers")).toBe("个人计算机");
    expect(t("settings.section.space-computers")).toBe("Space 计算机");
  });

  it("names whether the User or the Space reached the Hosted Computer limit", () => {
    expect(t("settings.computers.desktop.userFull")).toBe(
      "You have reached your Hosted Computer limit.",
    );
    expect(t("settings.computers.desktop.full")).toBe(
      "This Space has reached its Hosted Computer limit.",
    );
    flush(() => setLocale("zh-CN"));
    expect(t("settings.computers.desktop.userFull")).toBe("你的托管计算机数量已达上限。");
    expect(t("settings.computers.desktop.full")).toBe("这个 Space 的托管计算机数量已达上限。");
  });

  it("states the Hosted Computer quota bounds and the relation between them", () => {
    expect(t("settings.computers.quotas.range")).toBe("Enter a whole number from 1 to 4294967295.");
    expect(t("settings.computers.quotas.relation")).toBe("Per User cannot exceed Per Space.");
    flush(() => setLocale("zh-CN"));
    expect(t("settings.computers.quotas.range")).toBe("请输入 1 到 4294967295 之间的整数。");
    expect(t("settings.computers.quotas.relation")).toBe("每位用户配额不能超过每个 Space 配额。");
  });

  it("names the moved Settings blocks and states", () => {
    expect(t("settings.preferences.note")).toBe(
      "Appearance, language, and Run details apply to this browser; Sending and Approvals apply to every client.",
    );
    expect(t("settings.devices.title")).toBe("Terminal sign-in");
    expect(t("settings.catalog.title")).toBe("Model catalog");
    expect(t("settings.general.state.on")).toBe("On");
    expect(t("settings.general.state.off")).toBe("Off");
    expect(t("settings.general.state.paused")).toBe("Paused");
    expect(t("settings.general.state.running")).toBe("Running");
    expect(t("settings.notifications.device.title")).toBe("This device");
    expect(t("settings.notifications.device.unsupported")).toBe(
      "This browser cannot receive notifications.",
    );
    flush(() => setLocale("zh-CN"));
    expect(t("settings.preferences.note")).toBe(
      "外观、语言和运行详情仅影响当前浏览器；发送和审批应用于你的全部客户端。",
    );
    expect(t("settings.devices.title")).toBe("终端登录");
    expect(t("settings.catalog.title")).toBe("模型目录");
    expect(t("settings.general.state.on")).toBe("已开启");
    expect(t("settings.general.state.off")).toBe("已关闭");
    expect(t("settings.general.state.paused")).toBe("已暂停");
    expect(t("settings.general.state.running")).toBe("运行中");
    expect(t("settings.notifications.device.title")).toBe("这台设备");
    expect(t("settings.notifications.device.unsupported")).toBe("此浏览器无法接收通知。");
  });

  it("names Account list recovery and the terminal approval page", () => {
    expect(t("settings.account.sessions.loading")).toBe("Loading sessions…");
    expect(t("settings.account.sessions.empty")).toBe("No other sessions.");
    expect(t("settings.account.sessions.error")).toBe("Sessions could not be read.");
    expect(t("settings.account.sessions.retry")).toBe("Try again");
    expect(
      t("device.approval.title", {
        name: "Nova",
        role: "Owner",
      }),
    ).toBe("A terminal wants to sign in as Nova (Owner)");
    expect(
      t("device.approval.titleNamed", {
        client: "pluto · pts-2",
        name: "Nova",
        role: "Owner",
      }),
    ).toBe('Terminal "pluto · pts-2" wants to sign in as Nova (Owner)');
    expect(t("device.approval.allow")).toBe("Allow");
    expect(t("device.approval.decline")).toBe("Decline");
    expect(t("device.approval.allowing")).toBe("Allowing…");
    expect(t("device.approval.declining")).toBe("Declining…");
    expect(t("device.approval.note")).toContain("decline");
    expect(t("device.approved.title")).toBe("Terminal signed in");
    expect(t("device.approved.sessions")).toBe("Manage in Sessions");
    expect(t("device.declined.title")).toBe("Canceled. The terminal will not sign in");
    expect(t("device.declined.sub")).toBe("The terminal has been told.");
    expect(t("device.declined.back")).toBe("Back to Neha");
    expect(t("device.invalid.sub")).toContain("15 minutes");
    expect(t("device.signin.banner", { code: "ABCD-EFGH" })).toBe(
      "Sign in to allow the terminal (code ABCD-EFGH)",
    );
    expect(t("settings.account.authenticator.copy")).toBe("Copy key");
    expect(t("settings.account.authenticator.copied")).toBe("Key copied");
    expect(t("settings.account.authenticator.copy.failed")).toContain("Select it");

    flush(() => setLocale("zh-CN"));
    expect(t("settings.account.sessions.loading")).toBe("正在加载会话…");
    expect(t("settings.account.sessions.empty")).toBe("没有其他会话。");
    expect(t("settings.account.sessions.error")).toBe("无法读取会话列表。");
    expect(t("settings.account.sessions.retry")).toBe("重试");
    expect(
      t("device.approval.title", {
        name: "Nova",
        role: "所有者",
      }),
    ).toBe("一台终端请求以 Nova（所有者）身份登录");
    expect(
      t("device.approval.titleNamed", {
        client: "pluto · pts-2",
        name: "Nova",
        role: "所有者",
      }),
    ).toBe("终端“pluto · pts-2”请求以 Nova（所有者）身份登录");
    expect(t("device.approval.allow")).toBe("同意登录");
    expect(t("device.approval.decline")).toBe("拒绝");
    expect(t("device.approval.allowing")).toBe("正在同意…");
    expect(t("device.approval.declining")).toBe("正在拒绝…");
    expect(t("device.approval.note")).toContain("请拒绝");
    expect(t("device.approved.title")).toBe("终端已登录");
    expect(t("device.approved.sessions")).toBe("在“会话”中管理");
    expect(t("device.declined.title")).toBe("已取消，终端不会登录");
    expect(t("device.declined.sub")).toBe("终端已收到这次结果。");
    expect(t("device.declined.back")).toBe("返回 Neha");
    expect(t("device.invalid.sub")).toContain("15 分钟");
    expect(t("device.signin.banner", { code: "ABCD-EFGH" })).toBe(
      "登录后即可同意终端登录（码 ABCD-EFGH）",
    );
    expect(t("settings.account.authenticator.copy")).toBe("复制密钥");
    expect(t("settings.account.authenticator.copied")).toBe("密钥已复制");
    expect(t("settings.account.authenticator.copy.failed")).toContain("手动");
  });

  it("removes the retired Settings approval copy", () => {
    for (const catalog of Object.values(catalogs)) {
      for (const key of [
        "settings.devices.hint",
        "settings.devices.confirm",
        "settings.devices.confirm.hint",
        "settings.devices.code",
        "settings.devices.placeholder",
        "settings.devices.action",
        "settings.devices.approving",
        "settings.devices.warning",
        "settings.devices.approved",
      ]) {
        expect(catalog).not.toHaveProperty(key);
      }
    }
  });

  it("guides a Hosted Account to Your Spaces without promising root security controls", () => {
    expect(t("settings.account.yourSpaces.title")).toBe("Your Spaces");
    expect(t("settings.account.yourSpaces.open")).toBe("Open Your Spaces");
    expect(t("settings.account.yourSpaces.note")).toContain("manage the Spaces");
    expect(t("settings.account.yourSpaces.note")).not.toMatch(/passkey|authenticator/i);
    expect(t("settings.account.yourSpaces.unavailable")).toBe(
      "Your Spaces is unavailable for this Space.",
    );

    flush(() => setLocale("zh-CN"));
    expect(t("settings.account.yourSpaces.title")).toBe("你的 Space");
    expect(t("settings.account.yourSpaces.open")).toBe("打开你的 Space");
    expect(t("settings.account.yourSpaces.note")).toContain("管理账号中的 Space");
    expect(t("settings.account.yourSpaces.note")).not.toMatch(/通行密钥|验证器/);
    expect(t("settings.account.yourSpaces.unavailable")).toBe("此 Space 暂无法使用“你的 Space”。");
  });

  it("invites a User to join as a Member, never as the Admin", () => {
    expect(t("auth.join.hint")).toBe(
      "Create your account with a display name and a password. The invitation works once, while the Space runs.",
    );
    flush(() => setLocale("zh-CN"));
    expect(t("auth.join.hint")).toBe(
      "用显示名称和密码创建你的账号。邀请只能使用一次，且仅在 Space 运行期间有效。",
    );
  });

  it("names the state a roster row shows, in the reader's language", () => {
    expect(t("roster.waiting")).toBe("Waiting on you");
    expect(t("roster.waiting.reason", { reason: "shell · printf hi" })).toBe(
      "Waiting on you: shell · printf hi",
    );
    expect(t("roster.unread")).toBe("Unread activity");
    expect(t("chat.working")).toBe("Working");
    expect(t("chat.working.plan", { done: 3, total: 7 })).toBe("Working 3/7");
    expect(t("chat.failed")).toBe("Failed");
    flush(() => setLocale("zh-CN"));
    expect(t("roster.waiting")).toBe("在等你");
    expect(t("roster.waiting.reason", { reason: "shell" })).toBe("在等你：shell");
    expect(t("roster.unread")).toBe("未读活动");
    expect(t("chat.working")).toBe("正在处理");
    expect(t("chat.working.plan", { done: 3, total: 7 })).toBe("正在处理 3/7");
    expect(t("chat.failed")).toBe("已失败");
  });

  it("names the roster's actions in the reader's language", () => {
    expect(t("roster.nav")).toBe("Primary navigation");
    expect(t("settings.back")).toBe("Back to Settings");
    expect(t("roster.start")).toBe("Start a Chat");
    expect(t("roster.startChat", { name: "Nova" })).toBe("Start a Chat with Nova");
    expect(t("roster.plugins")).toBe("Plugins");
    expect(t("roster.settings")).toBe("Settings");
    expect(t("roster.signOut")).toBe("Sign out");
    expect(t("roster.role.owner")).toBe("Owner");
    expect(t("bots.new")).toBe("New Bot");
    flush(() => setLocale("zh-CN"));
    expect(t("roster.nav")).toBe("主导航");
    expect(t("settings.back")).toBe("返回设置");
    expect(t("roster.start")).toBe("开始聊天");
    expect(t("roster.startChat", { name: "Nova" })).toBe("和 Nova 打个招呼");
    expect(t("roster.plugins")).toBe("插件");
    expect(t("roster.settings")).toBe("设置");
    expect(t("roster.signOut")).toBe("退出登录");
    expect(t("roster.role.admin")).toBe("管理员");
    expect(t("bots.new")).toBe("新建 Bot");
  });

  it("says a Message queues another request, and names Stop", () => {
    expect(t("chat.composer.queued", { name: "Scout" })).toContain("Scout");
    expect(t("chat.composer.queued", { name: "Scout" })).toContain("queues another request");
    expect(t("chat.stop")).toBe("Stop");
    expect(t("chat.stopped")).toBe("Stopped");
    expect(t("chat.stop.aria", { name: "Scout" })).toContain("Scout");
    flush(() => setLocale("zh-CN"));
    expect(t("chat.composer.queued", { name: "Scout" })).toContain("Scout");
    expect(t("chat.composer.queued", { name: "Scout" })).toContain("排队");
    expect(t("chat.stop")).toBe("停止");
    expect(t("chat.stopped")).toBe("已停止");
  });

  it("keeps implementation copy out of the client", () => {
    expect(t("auth.fine")).not.toContain("HttpOnly");
    expect(t("auth.password.hint")).not.toContain("byte");
    flush(() => setLocale("zh-CN"));
    expect(t("auth.fine")).not.toContain("HttpOnly");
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
});
