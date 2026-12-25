import { describe, expect, it } from "vitest";

import { isInAppBrowser } from "../push";
import {
  type ClientEnvFacts,
  clientEnvironmentFrom,
  detectClientPlatform,
  detectMacArchitecture,
  inNehaAndroidApp,
  inNehaDesktopApp,
  isIosBrowser,
  isIosSafari,
} from "./clientEnv";

// One user agent per shell the guidance tells apart, as the real clients send
// them (trimmed to the tokens the predicates read).
const UA = {
  wechatIos:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 MicroMessenger/8.0.49(0x18003132) NetType/WIFI Language/zh_CN",
  qqIos:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 QQ/8.9.58 CFNetwork/1490.0.4 Darwin/23.2.0",
  dingtalkIos:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 DingTalk/7.5.0",
  feishuAndroid:
    "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36 Lark/7.30.0 LarkLocale/zh_CN ChannelName/Feishu",
  weiboAndroid:
    "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36 Weibo (Android 14)",
  alipayAndroid:
    "Mozilla/5.0 (Linux; U; Android 14; zh-CN; Pixel 8 Build/UQ1A) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 UWS/3.22.2.60 Mobile Safari/537.36 UCBS/3.22.2.60_230802 NebulaSDK/1.8.100112 Nebula AlipayDefined(nt:WIFI,ws:360|0|3.0) AliApp(AP/10.5.36.8000) AlipayClient/10.5.36.8000 Language/zh-Hans",
  lineIos:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Mobile/15E148 Line/15.1.0",
  iosSafari:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Mobile/15E148 Safari/604.1",
  ipadAsMac:
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15",
  iosChrome:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) CriOS/126.0.6478.108 Mobile/15E148 Safari/604.1",
  iosFirefox:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) FxiOS/128.0 Mobile/15E148 Safari/605.1.15",
  iosEdge:
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) EdgiOS/126.0.2592.73 Mobile/15E148 Safari/605.1.15",
  androidChrome:
    "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Mobile Safari/537.36",
  androidWebView:
    "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36",
  androidWebViewWechat:
    "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36 XWEB/1260117 MMWEBSDK/20240404 MMWEBID/1234 MicroMessenger/8.0.49",
  nehaAndroid:
    "Mozilla/5.0 (Linux; Android 14; Pixel 8 Build/UQ1A; wv) AppleWebKit/537.36 (KHTML, like Gecko) Version/4.0 Chrome/126.0.0.0 Mobile Safari/537.36 NehaAndroid/2026.12.1",
  macChrome:
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36",
  macSafari:
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.5 Safari/605.1.15",
  windowsEdge:
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36 Edg/126.0.0.0",
  desktopShellSpace:
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Neha/2026.12.1 Chrome/126.0.0.0 Electron/31.0.0 Safari/537.36",
  linuxFirefox: "Mozilla/5.0 (X11; Linux x86_64; rv:128.0) Gecko/20100101 Firefox/128.0",
  chromeOs:
    "Mozilla/5.0 (X11; CrOS x86_64 14541.0.0) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36",
} as const;

const facts = (userAgent: string, platform = "Win32", maxTouchPoints = 0): ClientEnvFacts => ({
  userAgent,
  platform,
  maxTouchPoints,
});

describe("third-party in-app browsers", () => {
  it("are told apart from system browsers by their user agent", () => {
    for (const agent of [
      UA.wechatIos,
      UA.qqIos,
      UA.dingtalkIos,
      UA.feishuAndroid,
      UA.weiboAndroid,
      UA.alipayAndroid,
      UA.lineIos,
      UA.androidWebViewWechat,
    ]) {
      expect(isInAppBrowser(agent), agent).toBe(true);
    }
    for (const agent of [UA.iosSafari, UA.androidChrome, UA.androidWebView, UA.macSafari]) {
      expect(isInAppBrowser(agent), agent).toBe(false);
    }
  });

  it("does not mistake a token that merely contains the letters for the in-app browser", () => {
    expect(isInAppBrowser("Mozilla/5.0 (Linux; Android 14) MQQBrowser/13.1 Safari/537.36")).toBe(
      false,
    );
    expect(isInAppBrowser("Mozilla/5.0 (Macintosh) Inline/1.0 Safari/605.1.15")).toBe(false);
  });
});

describe("iOS browsers", () => {
  it("counts an iPad that reports itself as a Mac when it reports touch points", () => {
    expect(isIosBrowser(UA.iosSafari, "iPhone", 5)).toBe(true);
    expect(isIosBrowser(UA.ipadAsMac, "MacIntel", 5)).toBe(true);
    expect(isIosBrowser(UA.macSafari, "MacIntel", 0)).toBe(false);
  });

  it("is Safari only for the system browser, not for Chrome, Firefox, Edge, or an in-app browser", () => {
    expect(isIosSafari(UA.iosSafari, "iPhone", 5)).toBe(true);
    expect(isIosSafari(UA.ipadAsMac, "MacIntel", 5)).toBe(true);
    for (const agent of [
      UA.iosChrome,
      UA.iosFirefox,
      UA.iosEdge,
      "Mozilla/5.0 (iPhone; CPU iPhone OS 17_5 like Mac OS X) OPiOS/5.0.0 Mobile/15E148 Safari/604.1",
      UA.wechatIos,
      UA.qqIos,
      UA.dingtalkIos,
      UA.lineIos,
    ]) {
      expect(isIosSafari(agent, "iPhone", 5), agent).toBe(false);
      expect(isIosBrowser(agent, "iPhone", 5), agent).toBe(true);
    }
  });

  it("is never Safari off iOS", () => {
    expect(isIosSafari(UA.androidChrome, "Linux armv81", 5)).toBe(false);
    expect(isIosSafari(UA.macSafari, "MacIntel", 0)).toBe(false);
  });
});

describe("the Neha shells", () => {
  it("is the Desktop app with the bridge, and also without it when Electron names itself", () => {
    expect(inNehaDesktopApp(UA.desktopShellSpace, true)).toBe(true);
    expect(inNehaDesktopApp(UA.desktopShellSpace, false)).toBe(true);
    expect(inNehaDesktopApp(UA.macChrome, true)).toBe(true);
    // A plain desktop browser is not the shell, whatever its engine.
    expect(inNehaDesktopApp(UA.macChrome, false)).toBe(false);
    expect(inNehaDesktopApp(UA.windowsEdge, false)).toBe(false);
    expect(inNehaDesktopApp(UA.linuxFirefox, false)).toBe(false);
  });

  it("is the Android app for a tagged user agent and for an older untagged APK", () => {
    expect(inNehaAndroidApp(UA.nehaAndroid)).toBe(true);
    // The old APK: a system WebView that is not a third-party in-app browser.
    expect(inNehaAndroidApp(UA.androidWebView)).toBe(true);
  });

  it("is not the Android app for a system browser or for WeChat inside a WebView", () => {
    expect(inNehaAndroidApp(UA.androidChrome)).toBe(false);
    expect(inNehaAndroidApp(UA.androidWebViewWechat)).toBe(false);
    expect(inNehaAndroidApp(UA.feishuAndroid)).toBe(false);
    expect(inNehaAndroidApp(UA.iosSafari)).toBe(false);
  });
});

describe("the client platform", () => {
  it("names the six platforms a page can open on", () => {
    expect(detectClientPlatform(facts(UA.macChrome))).toBe("macos");
    expect(detectClientPlatform(facts(UA.windowsEdge))).toBe("windows");
    expect(detectClientPlatform(facts(UA.androidChrome))).toBe("android");
    expect(detectClientPlatform(facts(UA.iosSafari, "iPhone", 5))).toBe("ios");
    expect(detectClientPlatform(facts(UA.linuxFirefox))).toBe("linux");
    expect(detectClientPlatform(facts("Mozilla/5.0 (PlayStation; PlayStation 5/9.60)"))).toBe(
      "other",
    );
  });

  it("keeps an iPad reporting as a Mac on iOS rather than macOS", () => {
    expect(detectClientPlatform(facts(UA.ipadAsMac, "MacIntel", 5))).toBe("ios");
    expect(detectClientPlatform(facts(UA.macSafari, "MacIntel", 0))).toBe("macos");
  });

  it("does not call ChromeOS or a HarmonyOS PC Linux", () => {
    expect(detectClientPlatform(facts(UA.chromeOs))).toBe("other");
  });
});

describe("the Mac architecture", () => {
  it("reads the architecture Chromium exposes and treats x86 as the Intel build", async () => {
    const read = async (hints: string[]) => {
      expect(hints).toEqual(["architecture"]);
      return { architecture: "x86" };
    };
    expect(await detectMacArchitecture({ getHighEntropyValues: read })).toBe("x64");
    expect(
      await detectMacArchitecture({
        getHighEntropyValues: async () => ({ architecture: "arm" }),
      }),
    ).toBe("arm64");
  });

  it("defaults to Apple Silicon when the browser will not say, refuses, or fails", async () => {
    expect(await detectMacArchitecture()).toBe("arm64");
    expect(await detectMacArchitecture({})).toBe("arm64");
    expect(
      await detectMacArchitecture({
        getHighEntropyValues: async () => ({}),
      }),
    ).toBe("arm64");
    expect(
      await detectMacArchitecture({
        getHighEntropyValues: async () => {
          throw new Error("NotAllowedError");
        },
      }),
    ).toBe("arm64");
  });
});

describe("the answered client environment", () => {
  it("answers every question once for the live facts", () => {
    const wechat = clientEnvironmentFrom({
      userAgent: UA.wechatIos,
      navigatorPlatform: "iPhone",
      maxTouchPoints: 5,
      standalone: false,
      desktopShell: false,
    });
    expect(wechat).toMatchObject({
      platform: "ios",
      iosBrowser: true,
      iosSafari: false,
      inAppBrowser: true,
      inNehaDesktopApp: false,
      inNehaAndroidApp: false,
    });
    expect("userAgentData" in wechat).toBe(false);

    const shell = clientEnvironmentFrom({
      userAgent: UA.desktopShellSpace,
      navigatorPlatform: "MacIntel",
      maxTouchPoints: 0,
      standalone: true,
      desktopShell: true,
      userAgentData: { getHighEntropyValues: async () => ({ architecture: "arm" }) },
    });
    expect(shell).toMatchObject({
      platform: "macos",
      standalone: true,
      inNehaDesktopApp: true,
      iosSafari: false,
    });
    expect(shell.userAgentData).toBeDefined();
  });
});
