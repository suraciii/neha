import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import { locale, SUPPORTED_LOCALES, setLocale } from "@/shared/i18n";
import LocaleSwitch from "./LocaleSwitch";

afterEach(() => {
  cleanup();
  setLocale("en-US");
});

describe("LocaleSwitch", () => {
  it("lists every supported language in its native script with matching lang attributes", () => {
    const view = render(() => <LocaleSwitch />);
    const select = view.container.querySelector<HTMLSelectElement>("select.locale-switch__select");
    if (!select) throw new Error("no locale select");
    expect(select.value).toBe("en-US");
    const options = [...select.querySelectorAll("option")];
    expect(options.map((option) => [option.value, option.textContent, option.lang])).toEqual(
      SUPPORTED_LOCALES.map((item) => [item.value, item.nativeLabel, item.value]),
    );
  });

  it("reflects a Chinese locale already active before render", () => {
    setLocale("zh-CN");
    const view = render(() => <LocaleSwitch />);
    const select = view.container.querySelector<HTMLSelectElement>("select.locale-switch__select");
    if (!select) throw new Error("no locale select");
    expect(select.value).toBe("zh-CN");
  });

  it("switches the active interface language when another option is chosen", () => {
    const view = render(() => <LocaleSwitch />);
    const select = view.container.querySelector<HTMLSelectElement>("select.locale-switch__select");
    if (!select) throw new Error("no locale select");
    flush(() => fireEvent.change(select, { target: { value: "zh-CN" } }));
    expect(locale()).toBe("zh-CN");
    expect(select.value).toBe("zh-CN");
  });
});
