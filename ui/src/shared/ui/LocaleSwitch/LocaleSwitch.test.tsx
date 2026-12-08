// The switch names the language it would switch to in the interface's own
// words. The `lang` attribute belongs to the words actually rendered, so the
// English word "Chinese" is English, not a Chinese fragment.
import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

import { setLocale } from "@/shared/i18n";
import LocaleSwitch from "./LocaleSwitch";

afterEach(() => {
  cleanup();
  setLocale("en-US");
});

describe("LocaleSwitch", () => {
  it("marks the English word that names the other language as English", () => {
    const view = render(() => <LocaleSwitch />);
    const word = view.container.querySelector(".locale-switch span");
    if (!word) throw new Error("no locale word");
    expect(word.textContent).toBe("Chinese");
    expect(word.getAttribute("lang")).toBe("en-US");
  });

  it("keeps lang in step with the visible text in the Chinese interface", () => {
    setLocale("zh-CN");
    const view = render(() => <LocaleSwitch />);
    const word = view.container.querySelector(".locale-switch span");
    if (!word) throw new Error("no locale word");
    expect(word.textContent).toBe("English");
    expect(word.getAttribute("lang")).toBe("en-US");
  });
});
