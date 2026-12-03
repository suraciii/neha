import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import { locale, setLocale, t, toggleLocale } from "./i18n";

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
    expect(t("chat.aria", { name: "Quill" })).toBe("与 Quill 的 Chat");
  });

  it("keeps product terms and Chinese spacing", () => {
    flush(() => setLocale("zh-CN"));
    expect(t("chat.localComputer")).toBe("Local Computer");
    expect(t("chat.hostedComputer")).toBe("Hosted Computer");
    expect(t("chat.new.title", { name: "Nova" })).toBe("和 Nova 打个招呼。");
    expect(t("chat.aria", { name: "Nova" })).toBe("与 Nova 的 Chat");
    // The action that makes a Bot, in the User's words.
    expect(t("bots.new")).toBe("新建 Bot");
    expect(t("bots.new.computer")).toBe("Computer");
    expect(t("bots.new.computer.offline")).toContain("离线");
    expect(t("bots.new.noProvider")).toContain("Provider");
    // A Bot's memory copy names the Chat and the Bot with the catalog's spacing.
    expect(t("bot.memory.empty")).toBe("在 Chat 里让 Bot 记住一些事情。");
    expect(t("bot.memory.scope.owner")).toBe("所有者");
  });

  it("names what search covers in both locales", () => {
    expect(t("search.placeholder")).toBe("Search Messages, Files, Bots, and Groups");
    expect(t("search.kind.message")).toBe("Messages");
    expect(t("search.kind.group")).toBe("Groups");
    flush(() => setLocale("zh-CN"));
    // The placeholder names the kinds the contract lists, with the product
    // terms the Chinese catalog keeps in English.
    expect(t("search.placeholder")).toBe("搜索消息、文件、Bot 和 Group");
    expect(t("search.kind.bot")).toBe("Bot");
    expect(t("search.kind.group")).toBe("Group");
    expect(t("search.empty", { query: "预算" })).toBe("没有匹配“预算”的结果。");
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

  it("names the Appearance choices and their meaning", () => {
    expect(t("settings.section.appearance")).toBe("Appearance");
    expect(t("settings.appearance.system")).toBe("System");
    expect(t("settings.appearance.light")).toBe("Light");
    expect(t("settings.appearance.dark")).toBe("Dark");
    expect(t("settings.appearance.system.hint")).toContain("device");
    flush(() => setLocale("zh-CN"));
    expect(t("settings.section.appearance")).toBe("外观");
    expect(t("settings.appearance.system")).toBe("跟随系统");
    expect(t("settings.appearance.light")).toBe("浅色");
    expect(t("settings.appearance.dark")).toBe("深色");
    expect(t("settings.appearance.system.hint")).toContain("设备");
  });

  it("names per-User notification scopes separately from the device switch", () => {
    expect(t("notify.bot.mute", { name: "Scout" })).toBe("Mute notifications for Scout");
    expect(t("notify.group.unmute", { name: "Launch" })).toBe("Unmute notifications for Launch");
    expect(t("notify.space.label")).toBe("Space notifications");
    expect(t("notify.device.on")).toBe("Notifications are on for this device.");
    expect(t("settings.section.notifications")).toBe("Notifications");
    expect(t("settings.notifications.active.text")).toContain("reports only the conversation");
    flush(() => setLocale("zh-CN"));
    expect(t("notify.bot.mute", { name: "Scout" })).toBe("静音 Scout 的通知");
    expect(t("notify.group.unmute", { name: "Launch" })).toBe("取消 Launch 的通知静音");
    expect(t("notify.space.label")).toBe("Space 通知");
    expect(t("notify.device.on")).toBe("这台设备的通知已开启。");
    expect(t("settings.section.notifications")).toBe("通知");
    expect(t("settings.notifications.active.text")).toContain("只发送 Chat 或 Group");
  });

  it("invites a User to join as a Member, never as the Admin", () => {
    expect(t("auth.join.hint")).not.toContain("Admin");
    flush(() => setLocale("zh-CN"));
    expect(t("auth.join.hint")).not.toContain("管理员");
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
    expect(t("roster.start")).toBe("开始 Chat");
    expect(t("roster.startChat", { name: "Nova" })).toBe("和 Nova 打个招呼");
    expect(t("roster.plugins")).toBe("Plugins");
    expect(t("roster.settings")).toBe("设置");
    expect(t("roster.signOut")).toBe("登出");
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
    expect(t("chat.composer.queued", { name: "Scout" })).toContain("添加请求");
    expect(t("chat.stop")).toBe("停止");
    expect(t("chat.stopped")).toBe("已停止");
  });

  it("keeps implementation copy out of the client", () => {
    expect(t("auth.fine")).not.toContain("HttpOnly");
    expect(t("auth.password.hint")).not.toContain("byte");
    flush(() => setLocale("zh-CN"));
    expect(t("auth.fine")).not.toContain("HttpOnly");
    expect(t("setup.bot.nameHint")).not.toContain("任务板");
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
