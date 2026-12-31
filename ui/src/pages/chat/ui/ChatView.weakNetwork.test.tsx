import { fireEvent, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Commands } from "@/shared/api";
import { t } from "@/shared/i18n";
import { clearQuotaDismissals } from "@/shared/lib/browser";
import { account, useChatViewHooks, view } from "./ChatView.testkit";

useChatViewHooks();

function quotaCommands() {
  let state: "low" | "exhausted" = "low";
  const command = vi.fn(async (name: string) => {
    if (name === "quota_status") {
      return {
        member: {
          month_key: "2026-12",
          spent_micro_usd: state === "low" ? 9_000_000 : 10_000_000,
          limit_micro_usd: 10_000_000,
          mode: "default",
          resets_at: "2027-01-01T00:00:00Z",
          low_quota: state === "low",
          exhausted: state === "exhausted",
        },
        allow_personal_providers: true,
      };
    }
    return {};
  });
  return {
    commands: { command, isConnected: () => true } as unknown as Commands,
    command,
    setState(next: "low" | "exhausted") {
      state = next;
    },
  };
}

const dismiss = (screen: ReturnType<typeof view>) =>
  screen.queryByRole("button", { name: t("chat.quotaBanner.dismiss") });

describe("ChatView quota banner dismissal memory", () => {
  it("remembers a dismissal for the same account and conversation across mounts", async () => {
    const { commands, command } = quotaCommands();
    const first = view({ commands, conversationId: "h1" });
    await waitFor(() => expect(dismiss(first)).toBeTruthy());
    fireEvent.click(dismiss(first)!);
    await waitFor(() => expect(dismiss(first)).toBeNull());
    first.unmount();

    const readsBefore = command.mock.calls.filter(([name]) => name === "quota_status").length;
    const second = view({ commands, conversationId: "h1" });
    await waitFor(() =>
      expect(command.mock.calls.filter(([name]) => name === "quota_status").length).toBeGreaterThan(
        readsBefore,
      ),
    );
    await Promise.resolve();
    flush();
    expect(dismiss(second)).toBeNull();
  });

  it("shows the banner again when the reason changes or the context or account differs", async () => {
    const { commands, command, setState } = quotaCommands();
    const first = view({ commands, conversationId: "h1" });
    await waitFor(() => expect(dismiss(first)).toBeTruthy());
    fireEvent.click(dismiss(first)!);
    await waitFor(() => expect(dismiss(first)).toBeNull());
    first.unmount();

    // Same conversation and account with a different reason: low -> exhausted.
    setState("exhausted");
    const exhausted = view({ commands, conversationId: "h1" });
    await waitFor(() => expect(dismiss(exhausted)).toBeTruthy());
    fireEvent.click(dismiss(exhausted)!);
    await waitFor(() => expect(dismiss(exhausted)).toBeNull());
    exhausted.unmount();

    // Switching context: another conversation is isolated.
    const otherContext = view({ commands, conversationId: "h2" });
    await waitFor(() => expect(dismiss(otherContext)).toBeTruthy());
    otherContext.unmount();

    // Another account is isolated from the first account's dismissals.
    setState("low");
    const otherAccount = view({
      commands,
      conversationId: "h1",
      account: { ...account, id: "u2" },
    });
    await waitFor(() => expect(dismiss(otherAccount)).toBeTruthy());
    otherAccount.unmount();

    // Clearing the session (sign-out) forgets every dismissal.
    clearQuotaDismissals();
    const readsBefore = command.mock.calls.filter(([name]) => name === "quota_status").length;
    const afterSignOut = view({ commands, conversationId: "h1" });
    await waitFor(() =>
      expect(command.mock.calls.filter(([name]) => name === "quota_status").length).toBeGreaterThan(
        readsBefore,
      ),
    );
    await Promise.resolve();
    flush();
    expect(dismiss(afterSignOut)).toBeTruthy();
  });
});

describe("ChatView refresh-failed banner", () => {
  it("keeps one polite status line and swaps only the retry glyph to a spinner while retrying", async () => {
    const [revalidating, setRevalidating] = createSignal(false);
    const retry = vi.fn(async () => {});
    const screen = view({
      conversationRefreshFailed: true,
      conversationRevalidating: revalidating,
      onRetryConversationRefresh: retry,
    });
    const text = screen.getByText(t("chat.refreshFailed"));
    const banner = text.closest<HTMLElement>('[role="status"]');
    if (!banner) throw new Error("no refresh banner");
    expect(banner.getAttribute("aria-live")).toBe("polite");
    expect(banner.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-info");
    const button = screen.getByRole<HTMLButtonElement>("button", { name: t("boot.retry") });
    fireEvent.click(button);
    expect(retry).toHaveBeenCalledTimes(1);

    setRevalidating(true);
    flush();
    const busy = screen.getByRole<HTMLButtonElement>("button", { name: t("chat.loading") });
    expect(busy).toBe(button);
    expect(busy.disabled).toBe(true);
    expect(busy.getAttribute("aria-busy")).toBe("true");
    expect(busy.textContent).toContain(t("boot.retry"));
    expect(screen.getByText(t("chat.refreshFailed"))).toBe(text);

    setRevalidating(false);
    flush();
    expect(screen.getByRole<HTMLButtonElement>("button", { name: t("boot.retry") })).toBe(button);
    expect(button.disabled).toBe(false);
  });

  it("keeps the retry label for a silent background refresh", () => {
    const screen = view({
      conversationRefreshFailed: true,
      conversationRevalidating: true,
      conversationRefreshRetrying: () => false,
      onRetryConversationRefresh: async () => {},
    });
    const button = screen.getByRole<HTMLButtonElement>("button", { name: t("boot.retry") });
    expect(button.disabled).toBe(true);
    expect(button.getAttribute("aria-busy")).toBeNull();
    expect(button.textContent).toContain(t("boot.retry"));
  });
});
