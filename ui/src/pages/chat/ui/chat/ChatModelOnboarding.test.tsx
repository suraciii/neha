import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Account, Bot } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ChatModelOnboarding from "./ChatModelOnboarding";

const bot = { id: "b1", owner: "u1", name: "Scout" } as unknown as Bot;

function account(isAdmin: boolean): Account {
  return {
    id: isAdmin ? "u1" : "u2",
    display_name: "Ada",
    is_admin: isAdmin,
    role: isAdmin ? "admin" : "member",
  };
}

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the onboarding view`);
  return found;
}

function renderOnboarding(
  options: { isAdmin?: boolean; hasMessages?: boolean; onOpenModelsSettings?: () => void } = {},
) {
  return render(() => (
    <ChatModelOnboarding
      bot={bot}
      readiness="model_unavailable"
      account={account(options.isAdmin ?? false)}
      privateOwnBot
      allowPersonalProviders={false}
      personalModelDisabled
      hasMessages={options.hasMessages ?? false}
      vendors={[]}
      providerBusy={false}
      providerError={null}
      onOpenModelsSettings={options.onOpenModelsSettings}
    />
  ));
}

beforeEach(() => setLocale("en-US"));
afterEach(() => cleanup());

describe("ChatModelOnboarding when Space policy turned off Personal Models", () => {
  it("says no Space Model is available instead of asking to switch to one", () => {
    const view = renderOnboarding();
    expect(view.container.textContent).toContain(
      "This Space turned off Personal Models, and no Space Model is available yet.",
    );
    expect(view.container.textContent).not.toContain("Switch to a Space model to continue.");
    expect(view.container.textContent).toContain(
      "Ask the Space Admin to configure a shared model.",
    );
    expect(view.container.querySelector("[data-onboarding-switch-model]")).toBeNull();
    expect(view.container.querySelector("[data-onboarding-open-models]")).toBeNull();
  });

  it("offers the Admin the Models settings exit with the same explanation", () => {
    const onOpenModelsSettings = vi.fn();
    const view = renderOnboarding({ isAdmin: true, onOpenModelsSettings });
    expect(view.container.textContent).toContain(
      "This Space turned off Personal Models, and no Space Model is available yet.",
    );
    // Choosing another Model lives on the composer's own capsule; the prompt
    // never adds a second action for it.
    expect(view.container.querySelector("[data-onboarding-switch-model]")).toBeNull();
    expect(view.container.textContent).not.toContain("Switch to a Space model to continue.");
    const open = view.container.querySelector<HTMLButtonElement>("[data-onboarding-open-models]");
    if (!open) throw new Error("no Open Models settings button");
    fireEvent.click(open);
    expect(onOpenModelsSettings).toHaveBeenCalledTimes(1);
  });
});

function renderNeedsSetup(
  options: {
    isAdmin?: boolean;
    privateOwnBot?: boolean;
    allowPersonalProviders?: boolean;
    providerBusy?: boolean;
    onRecheckWorkspace?: () => Promise<void>;
  } = {},
) {
  return render(() => (
    <ChatModelOnboarding
      bot={bot}
      readiness="needs_setup"
      account={account(options.isAdmin ?? false)}
      privateOwnBot={options.privateOwnBot ?? false}
      allowPersonalProviders={options.allowPersonalProviders ?? false}
      hasMessages={false}
      vendors={[]}
      providerBusy={options.providerBusy ?? false}
      providerError={null}
      onConnectVendor={async () => false}
      onProvider={async () => false}
      onRecheckWorkspace={options.onRecheckWorkspace}
    />
  ));
}

describe("ChatModelOnboarding for a first missing Model", () => {
  it("offers a Member with a private own Bot the personal-model step and marks it private", () => {
    const view = renderNeedsSetup({ privateOwnBot: true, allowPersonalProviders: true });
    expect(view.container.querySelector(".chat-onboarding--welcome")).toBeTruthy();
    expect(view.container.querySelector(".chat-onboarding--empty")).toBeTruthy();
    expect(view.container.querySelector(".chat-welcome__avatar .bav")).toBeTruthy();
    expect(view.container.textContent).toContain("Hi, I'm Scout");
    expect(view.container.textContent).toContain(
      "This Space doesn't have a model yet. Ask a Space Admin to connect one.",
    );
    expect(view.container.querySelector("[data-onboarding-open-models]")).toBeNull();
    expect(element(view.container, ".chat-onboarding__personal-hint").textContent).toBe(
      "Personal models are only for your own Chat with this Bot.",
    );
    const toggle = element<HTMLButtonElement>(view.container, "[data-onboarding-personal-toggle]");
    expect(toggle.textContent).toBe("Connect my personal model");
    flush(() => fireEvent.click(toggle));
    expect(view.container.querySelector(".provider-connect")).toBeTruthy();
    expect(view.container.textContent).toContain(
      "Personal models are only for your own Chat with this Bot.",
    );
  });

  it("keeps the personal step and the Admin exit out of a Member's welcome when not allowed", () => {
    const view = renderNeedsSetup({ privateOwnBot: false, allowPersonalProviders: true });
    expect(view.container.querySelector("[data-onboarding-personal-toggle]")).toBeNull();
    expect(view.container.querySelector("[data-onboarding-open-models]")).toBeNull();
    // No read callback means no empty control; the real app always passes one.
    expect(view.container.querySelector("[data-onboarding-recheck]")).toBeNull();
    expect(view.container.textContent).toContain(
      "This Space doesn't have a model yet. Ask a Space Admin to connect one.",
    );
  });

  it("runs Check again once, disables it while reading, and reports that no Model appeared", async () => {
    let release = () => {};
    const recheck = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          release = resolve;
        }),
    );
    const view = renderNeedsSetup({ onRecheckWorkspace: recheck });
    const button = element<HTMLButtonElement>(view.container, "[data-onboarding-recheck]");
    expect(button.textContent).toBe("Check again");
    flush(() => fireEvent.click(button));
    expect(recheck).toHaveBeenCalledTimes(1);
    expect(button.disabled).toBe(true);
    expect(button.getAttribute("aria-busy")).toBe("true");
    flush(() => fireEvent.click(button));
    expect(recheck).toHaveBeenCalledTimes(1);
    release();
    await waitFor(() => expect(button.disabled).toBe(false));
    expect(view.container.querySelector('[role="status"]')?.textContent).toBe(
      "No model is available yet.",
    );
  });

  it("waits out a background workspace read without turning Check again busy", () => {
    const view = renderNeedsSetup({ providerBusy: true, onRecheckWorkspace: async () => {} });
    const button = element<HTMLButtonElement>(view.container, "[data-onboarding-recheck]");
    expect(button.disabled).toBe(true);
    expect(button.textContent).toBe("Check again");
    expect(button.getAttribute("aria-busy")).toBeNull();
  });

  it("uses a recovery title instead of a greeting when the prompt sits under history", () => {
    const view = render(() => (
      <ChatModelOnboarding
        bot={bot}
        readiness="needs_setup"
        account={account(false)}
        privateOwnBot={false}
        allowPersonalProviders={false}
        hasMessages
        vendors={[]}
        providerBusy={false}
        providerError={null}
      />
    ));
    expect(view.container.querySelector(".chat-onboarding--inline")).toBeTruthy();
    expect(element(view.container, ".chat-welcome__title").textContent).toBe("Model not ready yet");
    expect(view.container.querySelector(".chat-welcome__avatar")).toBeNull();
  });

  it("hides the no-Model claim on a failed read and moves focus to the retry", async () => {
    const [readFailed, setReadFailed] = createSignal(false);
    const recheck = vi.fn(async () => {
      setReadFailed(true);
    });
    const view = render(() => (
      <ChatModelOnboarding
        bot={bot}
        readiness="needs_setup"
        account={account(false)}
        privateOwnBot={false}
        allowPersonalProviders={false}
        hasMessages={false}
        vendors={[]}
        providerBusy={false}
        providerError="The Space cannot complete this request."
        readFailed={readFailed()}
        onRecheckWorkspace={recheck}
      />
    ));
    const button = element<HTMLButtonElement>(view.container, "[data-onboarding-recheck]");
    button.focus();
    flush(() => fireEvent.click(button));
    await waitFor(() => {
      const retry = element<HTMLButtonElement>(view.container, ".banner__retry");
      expect(retry.disabled).toBe(false);
      expect(document.activeElement).toBe(retry);
    });
    expect(view.container.querySelector(".chat-welcome__copy")).toBeNull();
  });

  it("moves focus to the unavailable prompt when Check again finds an unusable Model", async () => {
    const onOpenModelsSettings = vi.fn();
    const [readiness, setReadiness] = createSignal<"needs_setup" | "model_unavailable">(
      "needs_setup",
    );
    const recheck = vi.fn(async () => {
      setReadiness("model_unavailable");
    });
    const view = render(() => (
      <ChatModelOnboarding
        bot={bot}
        readiness={readiness()}
        account={account(true)}
        privateOwnBot
        allowPersonalProviders={false}
        personalModelDisabled
        hasMessages={false}
        vendors={[]}
        providerBusy={false}
        providerError={null}
        onRecheckWorkspace={recheck}
        onOpenModelsSettings={onOpenModelsSettings}
      />
    ));
    const button = element<HTMLButtonElement>(view.container, "[data-onboarding-recheck]");
    button.focus();
    flush(() => fireEvent.click(button));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element<HTMLButtonElement>(view.container, "[data-onboarding-open-models]"),
      ),
    );
    expect(view.container.querySelector('[data-chat-onboarding="model_unavailable"]')).toBeTruthy();
  });
});

describe("ChatModelOnboarding language switch", () => {
  it("shows the switch at the first-run screen corner and switches the prompt to Chinese", () => {
    const view = renderOnboarding();
    const zone = view.container.querySelector(".chat-onboarding__locale");
    expect(zone).not.toBeNull();
    const select = zone?.querySelector<HTMLSelectElement>("select.locale-switch__select");
    if (!select) throw new Error("no locale select");
    expect(select.getAttribute("aria-label")).toBe("Language");
    expect(select.value).toBe("en-US");

    flush(() => fireEvent.change(select, { target: { value: "zh-CN" } }));
    expect(select.value).toBe("zh-CN");
    expect(view.container.textContent).toContain("当前 Space 已停用个人模型");
  });

  it("leaves the inline onboarding turn above existing messages without a switch", () => {
    const view = renderOnboarding({ hasMessages: true });
    expect(view.container.querySelector("[data-chat-onboarding]")).not.toBeNull();
    expect(view.container.querySelector(".chat-onboarding__locale")).toBeNull();
  });
});

describe("ChatModelOnboarding first-run language switch", () => {
  it("shows the switch on the needs_setup welcome card", () => {
    const view = renderNeedsSetup({ isAdmin: true });
    expect(view.container.querySelector(".chat-onboarding--welcome")).toBeTruthy();
    const zone = view.container.querySelector(".chat-onboarding__locale");
    expect(zone).not.toBeNull();
    const select = zone?.querySelector("select.locale-switch__select");
    expect(select).not.toBeNull();
  });

  it("shows an Open Credits link and keeps BYOK behind a secondary toggle when Deployment credit is blocked", () => {
    const view = render(() => (
      <ChatModelOnboarding
        bot={bot}
        readiness="needs_setup"
        account={account(true)}
        privateOwnBot
        allowPersonalProviders
        hasMessages={false}
        vendors={[]}
        deploymentCreditBlocked
        billingUrl="https://neha.example/console/billing"
        providerBusy={false}
        providerError={null}
        onConnectVendor={async () => true}
        onProvider={async () => true}
      />
    ));
    expect(view.container.textContent).toContain("No Credits are active on this Account yet.");
    const link = view.getByRole<HTMLAnchorElement>("link", { name: "Open Credits" });
    expect(link.getAttribute("href")).toBe("https://neha.example/console/billing");
    // BYOK form stays collapsed behind a calm secondary toggle until requested.
    expect(view.container.querySelector("form")).toBeNull();
    const toggle = element<HTMLButtonElement>(
      view.container,
      "[data-onboarding-space-byok-toggle]",
    );
    flush(() => fireEvent.click(toggle));
    expect(view.container.querySelector("form")).not.toBeNull();
  });
});
