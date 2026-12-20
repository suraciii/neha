import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Commands, McpServer, VaultEntry } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { VAULT_SECRET_SCHEMA } from "@/test/fakeSpace/vault";
import VaultPage, { type VaultHead } from "./VaultPage";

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

describe("VaultPage phone subpages", () => {
  const entry = {
    entry: "e1",
    kind: "secret",
    name: "prod-key",
    label: "Production key",
    hint: "",
    bots: "all",
    values: {},
    readable: true,
    last_used: null,
    owner: "u1",
    template: "secret",
    schema: VAULT_SECRET_SCHEMA,
    variables: [],
  } satisfies VaultEntry;

  it("marks the entry page at depth 1 and its edit pages at depth 2", async () => {
    const heads: Array<VaultHead | null> = [];
    const command = vi.fn(async (name: string) => (name === "mcp_list" ? [] : []));
    const view = render(() => (
      <VaultPage
        mcpEvents={() => 0}
        commands={{ command } as unknown as Commands}
        bots={() => []}
        entries={() => [entry]}
        status={() => "ready"}
        onRefresh={async () => "ready"}
        onOpenPlugins={() => {}}
        onHead={(head) => {
          heads.push(head);
        }}
      />
    ));
    await waitFor(() =>
      expect(view.container.querySelector('[data-vault-entry="e1"]')).toBeTruthy(),
    );

    const entryButton = view.container.querySelector<HTMLButtonElement>(".vault-entry__button");
    if (!entryButton) throw new Error("the Vault entry button is missing");
    flush(() => fireEvent.click(entryButton));
    await waitFor(() => expect(view.container.querySelector(".vault-detail")).toBeTruthy());
    expect(heads.at(-1)?.subpageDepth).toBe(1);

    const action = (label: string) => {
      const found = Array.from(view.container.querySelectorAll<HTMLButtonElement>("button")).find(
        (button) => button.textContent?.trim() === label,
      );
      if (!found) throw new Error(`no ${label} action`);
      return found;
    };
    flush(() => fireEvent.click(action(t("vault.action.edit"))));
    await waitFor(() => expect(heads.at(-1)?.subpageDepth).toBe(2));
    flush(() => heads.at(-1)?.onBack?.());
    await waitFor(() => expect(view.container.querySelector(".vault-detail")).toBeTruthy());
    expect(heads.at(-1)?.subpageDepth).toBe(1);

    flush(() => fireEvent.click(action(t("vault.action.replace"))));
    await waitFor(() => expect(heads.at(-1)?.subpageDepth).toBe(2));
  });
});
