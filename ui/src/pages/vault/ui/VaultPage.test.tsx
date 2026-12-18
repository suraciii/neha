import { cleanup, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Commands, McpServer } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import VaultPage from "./VaultPage";

const server: McpServer = {
  server: "s1",
  name: "Search",
  url: "https://mcp.example.com/search",
  scope: "space",
  user: null,
  by: "u1",
  by_name: "Ada",
  connected: true,
  credential: "space",
};

function renderVault(soloLocal?: boolean) {
  const command = vi.fn(async (name: string) => (name === "mcp_list" ? [server] : []));
  const view = render(() => (
    <VaultPage
      mcpEvents={() => 0}
      commands={{ command } as unknown as Commands}
      bots={() => []}
      entries={() => []}
      status={() => "ready"}
      soloLocal={soloLocal}
      onRefresh={async () => "ready"}
      onOpenPlugins={() => {}}
    />
  ));
  return { view, command };
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("VaultPage MCP credentials", () => {
  it("omits the multi-person origin and credential suffix in a personal Local Deployment", async () => {
    const solo = renderVault(true);
    await waitFor(() =>
      expect(solo.view.container.querySelector('[data-vault-mcp="s1"]')).toBeTruthy(),
    );
    const soloMeta = solo.view.container.querySelector('[data-vault-mcp="s1"] .vault-entry__meta');
    expect(soloMeta?.textContent?.startsWith(t("vault.mcp.connected"))).toBe(true);
    expect(soloMeta?.textContent).toContain(t("vault.mcp.connected"));
    expect(soloMeta?.textContent).not.toContain(t("vault.mcp.credential.space"));
    expect(soloMeta?.textContent).not.toContain(t("vault.mcp.credential.user"));
    expect(soloMeta?.textContent).not.toContain(`${t("vault.mcp.scope.space")} ·`);
    expect(soloMeta?.textContent).not.toContain("Ada");
    solo.view.unmount();

    // A Hosted or multi-member Local Space keeps the scope, owner, and
    // credential suffix.
    const shared = renderVault();
    await waitFor(() =>
      expect(shared.view.container.querySelector('[data-vault-mcp="s1"]')).toBeTruthy(),
    );
    const sharedMeta = shared.view.container.querySelector(
      '[data-vault-mcp="s1"] .vault-entry__meta',
    );
    expect(sharedMeta?.textContent).toContain(t("vault.mcp.scope.space"));
    expect(sharedMeta?.textContent).toContain("Ada");
    expect(sharedMeta?.textContent).toContain(t("vault.mcp.credential.space"));
    shared.view.unmount();
  });
});
