import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { McpServer } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { stubMatchMedia } from "@/test/browserEnv";
import { button, element, maybeButton, type View } from "@/test/view";
import type { ServerOAuthInfo } from "../model/library";
import PluginConnection, { type PluginConnectionProps } from "./PluginConnection";

const server: McpServer = {
  server: "s1",
  name: "Search",
  url: "https://mcp.example.com/search",
  scope: "space",
  user: null,
  by: "u1",
  by_name: "Ada",
  connected: true,
  credential: "user",
};

function oauthInfo(): ServerOAuthInfo {
  return {
    server: server.server,
    url: server.url ?? "",
    issuer: "https://auth.example.com",
    redirect_uri: "http://localhost:7337/api/mcp/oauth/callback",
    registration_supported: false,
    scopes_supported: [],
    sign_in_ready: false,
    reason: "client_required",
  };
}

function oauthReadyInfo(): ServerOAuthInfo {
  return { ...oauthInfo(), sign_in_ready: true, reason: undefined };
}

function renderConnection(overrides: Partial<PluginConnectionProps> = {}) {
  const onOAuthInfo = vi.fn(async () => oauthInfo());
  const onOAuthClientSet = vi.fn(async () => true);
  const onSignIn = vi.fn(async () => {});
  const onConnect = vi.fn(async () => {});
  const onDisconnect = vi.fn(async () => {});
  const props: PluginConnectionProps = {
    servers: [server],
    accountId: "u1",
    isAdmin: true,
    busy: false,
    onSignIn,
    onConnect,
    onDisconnect,
    onRetry: vi.fn(async () => {}),
    onOAuthInfo,
    onOAuthClientSet,
    onOAuthClientClear: vi.fn(async () => true),
    ...overrides,
  };
  const view = render(() => <PluginConnection {...props} />);
  flush();
  return {
    view,
    onOAuthInfo,
    onOAuthClientSet,
    onSignIn: props.onSignIn,
    onConnect: props.onConnect,
    onDisconnect: props.onDisconnect,
  };
}

async function openOAuth(view: View): Promise<HTMLElement> {
  flush(() => fireEvent.click(element(view, '[data-oauth-toggle="s1"]')));
  await waitFor(() =>
    expect(element(view, '[data-oauth-settings="s1"]').textContent).not.toContain(
      "Reading the OAuth settings",
    ),
  );
  return element<HTMLElement>(view, '[data-oauth-settings="s1"]');
}

function primaryButtons(root: ParentNode): HTMLButtonElement[] {
  return Array.from(root.querySelectorAll<HTMLButtonElement>("button")).filter((known) =>
    known.classList.contains("btn--primary"),
  );
}

function secretHint(view: View): HTMLElement {
  const input = element<HTMLInputElement>(view, 'input[name="oauth_client_secret_s1"]');
  const hint = input.closest(".field")?.querySelector<HTMLElement>(".field__hint");
  if (!hint) throw new Error("no secret hint");
  return hint;
}

function typeInto(view: View, name: string, value: string) {
  const input = element<HTMLInputElement>(view, `input[name="${name}"]`);
  flush(() => fireEvent.input(input, { target: { value } }));
  return input;
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("PluginConnection OAuth client form", () => {
  it("keeps a new client form neutral until the reader interacts", async () => {
    const { view } = renderConnection();
    await openOAuth(view);
    const hint = secretHint(view);

    // The default confidential method must not read as an error before the
    // reader touches the form.
    expect(hint.textContent).toBe("Kept in the Vault. Leave it empty for a public client.");
    expect(hint.classList.contains("field__hint--warn")).toBe(false);
    const save = button(view, "Save client");
    expect(save.disabled).toBe(true);

    typeInto(view, "oauth_client_id_s1", "client-123");
    expect(hint.textContent).toBe(
      "A confidential client needs its secret on every save. Enter one here, or choose No secret.",
    );
    expect(hint.classList.contains("field__hint--warn")).toBe(true);
    expect(save.disabled).toBe(true);

    typeInto(view, "oauth_client_secret_s1", "client-secret");
    expect(hint.textContent).toBe("Kept in the Vault. Leave it empty for a public client.");
    expect(hint.classList.contains("field__hint--warn")).toBe(false);
    expect(save.disabled).toBe(false);
  });

  it("saves a public client without leaving a missing-secret warning behind", async () => {
    const { view, onOAuthClientSet } = renderConnection();
    await openOAuth(view);
    const hint = secretHint(view);
    const secret = element<HTMLInputElement>(view, 'input[name="oauth_client_secret_s1"]');

    flush(() => fireEvent.click(button(view, "No secret")));
    expect(secret.disabled).toBe(true);
    expect(hint.classList.contains("field__hint--warn")).toBe(false);
    typeInto(view, "oauth_client_id_s1", "public-client");
    expect(hint.classList.contains("field__hint--warn")).toBe(false);

    const save = button(view, "Save client");
    expect(save.disabled).toBe(false);
    flush(() => fireEvent.click(save));
    await waitFor(() => expect(onOAuthClientSet).toHaveBeenCalled());
    expect(onOAuthClientSet.mock.calls[0]).toEqual([
      "s1",
      "user",
      "public-client",
      null,
      null,
      "none",
      true,
    ]);
    // Once saved the form resets to a fresh default, still without an error.
    await waitFor(() =>
      expect(secretHint(view).classList.contains("field__hint--warn")).toBe(false),
    );
    expect(secretHint(view).textContent).toBe(
      "Kept in the Vault. Leave it empty for a public client.",
    );
  });

  it("edits the resource indicator as a checkbox saved with the client", async () => {
    const { view, onOAuthClientSet } = renderConnection({
      servers: [
        {
          ...server,
          oauth_client: {
            client_id: "existing-client",
            has_secret: false,
            auth_method: "none",
            send_resource: true,
            source: "user",
          },
        },
      ],
    });
    await openOAuth(view);
    // The saved form uses a Checkbox, not an instant-apply Switch.
    expect(view.queryByRole("switch")).toBeNull();
    const indicator = element<HTMLInputElement>(
      view,
      '[data-form="oauth-client-s1"] input[type="checkbox"]',
    );
    expect(indicator.checked).toBe(true);

    flush(() => fireEvent.click(indicator));
    expect(indicator.checked).toBe(false);

    flush(() => fireEvent.click(button(view, "Save client")));
    await waitFor(() => expect(onOAuthClientSet).toHaveBeenCalled());
    expect(onOAuthClientSet.mock.calls[0]).toEqual([
      "s1",
      "user",
      "existing-client",
      null,
      null,
      "none",
      false,
    ]);
  });

  it("shows the missing-secret prompt when a prefilled confidential form is submitted", async () => {
    const { view, onOAuthClientSet } = renderConnection({
      servers: [
        {
          ...server,
          oauth_client: {
            client_id: "existing-client",
            has_secret: true,
            auth_method: "client_secret_basic",
            send_resource: true,
            source: "user",
          },
        },
      ],
    });
    await openOAuth(view);
    const hint = secretHint(view);
    expect(hint.classList.contains("field__hint--warn")).toBe(false);

    flush(() => fireEvent.submit(element<HTMLFormElement>(view, '[data-form="oauth-client-s1"]')));
    expect(hint.classList.contains("field__hint--warn")).toBe(true);
    expect(hint.textContent).toBe(
      "A confidential client needs its secret on every save. Enter one here, or choose No secret.",
    );
    expect(onOAuthClientSet).not.toHaveBeenCalled();
  });

  it("lets a Member save and remove their own OAuth app on a Space server", async () => {
    const onOAuthClientClear = vi.fn(async () => true);
    const { view, onOAuthClientSet } = renderConnection({
      isAdmin: false,
      onOAuthClientClear,
    });
    await openOAuth(view);
    expect(view.container.querySelector('[data-oauth-admin="s1"]')).toBeNull();
    const personal = element<HTMLElement>(view, '[data-oauth-personal="s1"]');
    expect(personal.textContent).toContain("My OAuth app");
    typeInto(view, "oauth_client_id_s1", "member-client");
    flush(() => fireEvent.click(button(view, "No secret")));
    flush(() => fireEvent.submit(element<HTMLFormElement>(view, '[data-form="oauth-client-s1"]')));
    await waitFor(() => expect(onOAuthClientSet).toHaveBeenCalled());
    expect(onOAuthClientSet.mock.calls[0]).toEqual([
      "s1",
      "user",
      "member-client",
      null,
      null,
      "none",
      true,
    ]);
    cleanup();

    const configured = renderConnection({
      isAdmin: false,
      onOAuthClientClear,
      servers: [
        {
          ...server,
          oauth_client: {
            client_id: "member-client",
            has_secret: false,
            auth_method: "none",
            send_resource: true,
            source: "user",
          },
          space_oauth_client: {
            client_id: "space-client",
            has_secret: true,
            auth_method: "client_secret_basic",
            send_resource: true,
            source: "space",
          },
        },
      ],
    });
    const panel = await openOAuth(configured.view);
    expect(panel.textContent).toContain("member-client");
    expect(panel.textContent).toContain("You");
    flush(() => fireEvent.click(button(configured.view, "Remove my app")));
    await waitFor(() => expect(button(configured.view, "Remove my app").disabled).toBe(false));
    flush(() => fireEvent.click(button(configured.view, "Remove my app")));
    await waitFor(() => expect(onOAuthClientClear).toHaveBeenCalledWith("s1", "user"));
  });

  it("keeps the Space OAuth app in the Admin folding section", async () => {
    const onOAuthClientClear = vi.fn(async () => true);
    const spaceClient = {
      client_id: "space-client",
      has_secret: true,
      auth_method: "client_secret_basic" as const,
      send_resource: true,
      source: "space" as const,
    };
    const { view, onOAuthClientSet } = renderConnection({
      isAdmin: true,
      onOAuthClientClear,
      servers: [{ ...server, oauth_client: spaceClient, space_oauth_client: spaceClient }],
    });
    const panel = await openOAuth(view);
    expect(panel.textContent).toContain(
      "Your sign-in currently uses the app configured by This Space.",
    );
    const admin = element<HTMLElement>(view, '[data-oauth-admin="s1"]');
    const summary = element<HTMLElement>(view, '[data-oauth-admin="s1"] summary');
    expect((admin as HTMLDetailsElement).open).toBe(false);
    expect(summary.getAttribute("aria-expanded")).toBe("false");
    expect(admin.textContent).toContain("Admin settings (Space OAuth app)");
    expect(admin.textContent).toContain("space-client");
    flush(() => fireEvent.click(summary));
    expect((admin as HTMLDetailsElement).open).toBe(true);
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    typeInto(view, "oauth_admin_client_id_s1", "new-space-client");
    const form = element<HTMLFormElement>(view, '[data-form="oauth_admin-client-s1"]');
    const none = Array.from(form.querySelectorAll("button")).find(
      (candidate) => candidate.textContent?.trim() === "No secret",
    );
    flush(() => fireEvent.click(none as HTMLButtonElement));
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(onOAuthClientSet).toHaveBeenCalled());
    expect(onOAuthClientSet.mock.calls[0]).toEqual([
      "s1",
      "space",
      "new-space-client",
      null,
      null,
      "none",
      true,
    ]);
    expect((admin as HTMLDetailsElement).open).toBe(true);
    flush(() => fireEvent.click(button(view, "Clear client")));
    await waitFor(() => expect(button(view, "Clear client").disabled).toBe(false));
    flush(() => fireEvent.click(button(view, "Clear client")));
    await waitFor(() => expect(onOAuthClientClear).toHaveBeenCalledWith("s1", "space"));
    expect((admin as HTMLDetailsElement).open).toBe(true);
  });

  it("keeps the Admin disclosure open and its draft across a background refresh", async () => {
    const [servers, setServers] = createSignal<McpServer[]>([{ ...server }]);
    const onOAuthInfo = vi.fn(async () => oauthInfo());
    const view = render(() => (
      <PluginConnection
        servers={servers()}
        accountId="u1"
        isAdmin={true}
        busy={false}
        onSignIn={vi.fn(async () => {})}
        onConnect={vi.fn(async () => {})}
        onDisconnect={vi.fn(async () => {})}
        onRetry={vi.fn(async () => {})}
        onOAuthInfo={onOAuthInfo}
        onOAuthClientSet={vi.fn(async () => true)}
        onOAuthClientClear={vi.fn(async () => true)}
      />
    ));
    flush();
    await openOAuth(view);
    const details = element<HTMLDetailsElement>(view, '[data-oauth-admin="s1"]');
    const summary = element<HTMLElement>(view, '[data-oauth-admin="s1"] summary');
    expect(details.open).toBe(false);
    flush(() => fireEvent.click(summary));
    expect(details.open).toBe(true);
    typeInto(view, "oauth_admin_client_id_s1", "draft-space-client");

    // A background mcp_list refresh replaces every server object.
    flush(() => setServers([{ ...server }]));
    const refreshed = element<HTMLDetailsElement>(view, '[data-oauth-admin="s1"]');
    expect(refreshed.open).toBe(true);
    expect(element<HTMLInputElement>(view, 'input[name="oauth_admin_client_id_s1"]').value).toBe(
      "draft-space-client",
    );
  });

  it("lets a personal server's owner save and clear its OAuth app without an Admin section", async () => {
    const onOAuthClientSet = vi.fn(async () => true);
    const onOAuthClientClear = vi.fn(async () => true);
    const personal: McpServer = {
      ...server,
      scope: "user",
      user: "u1",
      by: "u1",
    };
    const { view } = renderConnection({
      servers: [personal],
      isAdmin: true,
      onOAuthClientSet,
      onOAuthClientClear,
    });
    const panel = await openOAuth(view);
    expect(panel.querySelector("h4")).toBeNull();
    expect(panel.textContent).not.toContain("My OAuth app");
    expect(panel.textContent).toContain("No OAuth client is configured yet.");
    expect(view.container.querySelector('[data-oauth-admin="s1"]')).toBeNull();
    typeInto(view, "oauth_client_id_s1", "personal-client");
    flush(() => fireEvent.click(button(view, "No secret")));
    flush(() => fireEvent.submit(element<HTMLFormElement>(view, '[data-form="oauth-client-s1"]')));
    await waitFor(() => expect(onOAuthClientSet).toHaveBeenCalled());
    expect(onOAuthClientSet.mock.calls[0]).toEqual([
      "s1",
      "user",
      "personal-client",
      null,
      null,
      "none",
      true,
    ]);
    cleanup();

    const configured = renderConnection({
      servers: [
        {
          ...personal,
          oauth_client: {
            client_id: "personal-client",
            has_secret: false,
            auth_method: "none",
            send_resource: true,
            source: "space",
          },
        },
      ],
      isAdmin: true,
      onOAuthClientClear,
    });
    const configuredPanel = await openOAuth(configured.view);
    expect(configuredPanel.textContent).toContain("personal-client");
    expect(configured.view.container.querySelector('[data-oauth-admin="s1"]')).toBeNull();
    flush(() => fireEvent.click(button(configured.view, "Clear client")));
    await waitFor(() => expect(button(configured.view, "Clear client").disabled).toBe(false));
    flush(() => fireEvent.click(button(configured.view, "Clear client")));
    await waitFor(() => expect(onOAuthClientClear).toHaveBeenCalledWith("s1", "user"));
  });
});

describe("PluginConnection personal connections", () => {
  const disconnected: McpServer = {
    ...server,
    connected: false,
    credential: "none",
  };

  it("uses the reader's own credentials without a scope choice", async () => {
    const { view, onSignIn, onConnect } = renderConnection({
      servers: [disconnected],
      onOAuthInfo: vi.fn(async () => oauthReadyInfo()),
    });
    expect(view.container.querySelector('fieldset[aria-label="Connection access"]')).toBeNull();
    expect(view.container.textContent).not.toContain("Everyone in this Space");

    await waitFor(() => expect(maybeButton(view, t("integrations.signIn"))).toBeTruthy());
    flush(() => fireEvent.click(button(view, t("integrations.signIn"))));
    await waitFor(() => expect(onSignIn).toHaveBeenCalledWith("s1"));

    flush(() => fireEvent.click(button(view, t("plugins.connection.useToken"))));
    const token = element<HTMLInputElement>(view, 'input[name="connection_token_s1"]');
    flush(() => fireEvent.input(token, { target: { value: "secret" } }));
    flush(() => fireEvent.submit(token.closest("form") as HTMLFormElement));
    await waitFor(() => expect(onConnect).toHaveBeenCalledWith("s1", "secret"));
  });

  it("gives Admin and Member the same sign-in and disconnect controls", async () => {
    for (const isAdmin of [true, false]) {
      const { view, onSignIn, onDisconnect } = renderConnection({
        servers: [server],
        isAdmin,
      });
      expect(view.container.querySelector('fieldset[aria-label="Connection access"]')).toBeNull();
      expect(view.container.textContent).not.toContain("Connected by");
      expect(view.container.textContent).not.toContain("Ada");

      flush(() => fireEvent.click(button(view, t("plugins.connection.signInAgain"))));
      await waitFor(() => expect(onSignIn).toHaveBeenCalledWith("s1"));

      flush(() =>
        fireEvent.click(button(view, t("plugins.connection.disconnectNamed", { name: "Search" }))),
      );
      expect(onDisconnect).not.toHaveBeenCalled();
      flush(() => fireEvent.click(button(view, t("plugins.connection.disconnect"))));
      await waitFor(() => expect(onDisconnect).toHaveBeenCalledWith("s1", false));
      cleanup();
    }
  });

  it("keeps Sign in, not Sign in again, on a connected public server", async () => {
    const publicServer: McpServer = {
      ...server,
      connected: true,
      credential: "none",
    };
    const { view, onSignIn } = renderConnection({ servers: [publicServer] });
    expect(maybeButton(view, t("plugins.connection.signInAgain"))).toBeNull();
    flush(() => fireEvent.click(button(view, t("integrations.signIn"))));
    await waitFor(() => expect(onSignIn).toHaveBeenCalledWith("s1"));
  });

  it("shows the legacy Space credential notice and clear action only to an Admin", async () => {
    const authNeeded: McpServer = {
      ...disconnected,
      reason: "auth_required",
      legacy_space_credential: true,
    };
    const admin = renderConnection({
      servers: [authNeeded],
      isAdmin: true,
      onOAuthInfo: vi.fn(async () => ({ ...oauthInfo(), sign_in_ready: true, reason: undefined })),
    });
    expect(admin.view.container.textContent).toContain(
      "Connections are now per-person. This server still holds a retired Space-shared credential.",
    );
    expect(
      button(admin.view, t("plugins.connection.clearLegacySpaceNamed", { name: "Search" })),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        button(admin.view, t("plugins.connection.clearLegacySpaceNamed", { name: "Search" })),
      ),
    );
    flush(() => fireEvent.click(button(admin.view, t("plugins.connection.clearLegacySpace"))));
    await waitFor(() => expect(admin.onDisconnect).toHaveBeenCalledWith("s1", true));
    cleanup();

    const memberView = renderConnection({
      servers: [authNeeded],
      isAdmin: false,
      onOAuthInfo: vi.fn(async () => ({ ...oauthInfo(), sign_in_ready: true, reason: undefined })),
    });
    expect(memberView.view.container.textContent).not.toContain(
      "Connections are now per-person. This server still holds a retired Space-shared credential.",
    );
    expect(
      maybeButton(
        memberView.view,
        t("plugins.connection.clearLegacySpaceNamed", { name: "Search" }),
      ),
    ).toBeNull();
    cleanup();

    const cleared = renderConnection({
      servers: [{ ...authNeeded, legacy_space_credential: false }],
      isAdmin: true,
    });
    expect(cleared.view.container.textContent).not.toContain("Connections are now per-person.");
  });

  it("hides Sign in and auto-expands the token form when discovery requires a preconfigured OAuth client", async () => {
    const authNeeded: McpServer = {
      ...disconnected,
      reason: "auth_required",
    };
    const memberOAuth = vi.fn(async () => oauthInfo());
    const memberView = renderConnection({
      servers: [authNeeded],
      isAdmin: false,
      onOAuthInfo: memberOAuth,
    });
    await waitFor(() => expect(memberOAuth).toHaveBeenCalledWith("s1", false, true));
    await waitFor(() =>
      expect(memberView.view.queryByLabelText(t("integrations.token"))).toBeTruthy(),
    );
    expect(memberView.view.container.querySelector("[data-token-preferred]")).toBeTruthy();
    expect(memberView.view.queryByRole("button", { name: t("integrations.signIn") })).toBeNull();
    expect(maybeButton(memberView.view, t("plugins.connection.useToken"))).toBeNull();
    expect(memberView.view.getByLabelText(t("integrations.token"))).toBeTruthy();
    expect(memberView.view.container.textContent).toContain(
      "open OAuth client settings to configure",
    );
    expect(memberView.view.container.querySelector('[data-oauth-toggle="s1"]')).toBeTruthy();
    cleanup();

    const { view, onOAuthInfo } = renderConnection({
      servers: [authNeeded],
      isAdmin: true,
    });
    await waitFor(() => expect(onOAuthInfo).toHaveBeenCalledWith("s1", false, true));
    await waitFor(() => expect(view.queryByLabelText(t("integrations.token"))).toBeTruthy());
    expect(view.container.querySelector("[data-token-preferred]")).toBeTruthy();
    // Guaranteed-to-fail Sign in is hidden and the Access Token form opens automatically.
    expect(view.queryByRole("button", { name: t("integrations.signIn") })).toBeNull();
    expect(maybeButton(view, t("plugins.connection.useToken"))).toBeNull();
    expect(view.getByLabelText(t("integrations.token"))).toBeTruthy();
    const connectBtn = button(view, t("integrations.connect"));
    expect(connectBtn.className).toContain("btn--primary");
    expect(view.container.textContent).toContain(
      "Browser sign-in requires a preconfigured OAuth app on this server.",
    );
    // OAuth client settings stay folded until explicitly opened.
    expect(view.container.querySelector('[data-oauth-settings="s1"]')).toBeNull();
    expect(view.container.querySelector('[data-oauth-toggle="s1"]')).toBeTruthy();
  });

  it("shows GitHub PAT guidance and creation link only for the official built-in github plugin", async () => {
    const authNeeded: McpServer = {
      ...disconnected,
      name: "GitHub",
      url: "https://api.githubcopilot.com/mcp/",
      reason: "auth_required",
    };
    const { view } = renderConnection({
      servers: [authNeeded],
      packageName: "github",
      packageSource: "builtin://official",
    });
    await waitFor(() => expect(view.queryByLabelText(t("integrations.token"))).toBeTruthy());
    const link = view.getByRole("link", { name: "Create token on GitHub" }) as HTMLAnchorElement;
    expect(link.getAttribute("href")).toBe(
      "https://github.com/settings/personal-access-tokens/new",
    );
    expect(link.getAttribute("target")).toBe("_blank");
    expect(link.getAttribute("rel")).toBe("noopener noreferrer");
    expect(view.container.textContent).toContain(
      "Create a GitHub personal access token with repository and account read access.",
    );

    flush(() => setLocale("zh-CN"));
    expect(view.getByRole("link", { name: "前往 GitHub 创建令牌" })).toBeTruthy();
    expect(view.container.textContent).toContain(
      "在 GitHub 创建访问令牌（按需授予仓库与用户资料读取权限）。",
    );
    cleanup();

    // A third-party package named "github" does not receive official GitHub guidance.
    const external = renderConnection({
      servers: [authNeeded],
      packageName: "github",
      packageSource: "https://example.com/github.zip",
    });
    await waitFor(() =>
      expect(external.view.queryByLabelText(t("integrations.token"))).toBeTruthy(),
    );
    expect(external.view.queryByRole("link", { name: "Create token on GitHub" })).toBeNull();
  });

  it("shows GitHub OAuth App setup guidance only for the official built-in github plugin", async () => {
    const { view } = renderConnection({
      packageName: "github",
      packageSource: "builtin://official",
    });
    await openOAuth(view);
    const guide = element<HTMLElement>(view, '[data-oauth-guide="github"]');
    const link = guide.querySelector("a") as HTMLAnchorElement;
    expect(link.getAttribute("href")).toBe("https://github.com/settings/developers");
    expect(link.getAttribute("target")).toBe("_blank");
    expect(link.getAttribute("rel")).toBe("noopener noreferrer");
    expect(guide.textContent).toContain("Authorization callback URL");
    expect(guide.textContent).toContain("repo read:user");
    expect(guide.textContent).toContain("offline_access");

    flush(() => setLocale("zh-CN"));
    expect(guide.textContent).toContain("授权回调地址");
    expect(guide.textContent).toContain("repo read:user");
    expect(guide.textContent).toContain("offline_access");
    cleanup();

    const external = renderConnection({
      packageName: "github",
      packageSource: "https://example.com/github.zip",
    });
    await openOAuth(external.view);
    expect(external.view.container.querySelector('[data-oauth-guide="github"]')).toBeNull();
  });

  it("keeps the token entry and GitHub guide usable on a phone for a token-preferred server", async () => {
    stubMatchMedia({ width: 390 });
    const authNeeded: McpServer = {
      ...disconnected,
      name: "GitHub",
      url: "https://api.githubcopilot.com/mcp/",
      reason: "auth_required",
    };
    const onOAuthInfo = vi.fn(async () => oauthInfo());
    const { view, onConnect } = renderConnection({
      servers: [authNeeded],
      packageName: "github",
      packageSource: "builtin://official",
      onOAuthInfo,
    });
    await waitFor(() => expect(view.queryByLabelText(t("integrations.token"))).toBeTruthy());
    expect(
      view.getByRole("link", { name: t("plugins.connection.tokenGuide.githubLink") }),
    ).toBeTruthy();
    expect(view.container.querySelector("[data-token-preferred]")).toBeTruthy();
    expect(view.container.querySelectorAll('input[name="connection_token_s1"]')).toHaveLength(1);

    const input = element<HTMLInputElement>(view, 'input[name="connection_token_s1"]');
    flush(() => fireEvent.input(input, { target: { value: "ghp_phone_pat" } }));
    flush(() => fireEvent.submit(input.closest("form") as HTMLFormElement));
    await waitFor(() => expect(onConnect).toHaveBeenCalledWith("s1", "ghp_phone_pat"));
  });

  it("shows a historical stdio server's refusal and offers no token or sign-in", () => {
    const refusal =
      "this Space no longer supports stdio MCP servers: connect a cloud service instead";
    // A historical stdio row carries its guidance sentence at runtime; the
    // typed wire enum narrows known rows, so a fixture mirrors that sentence.
    const stdio: McpServer = {
      ...server,
      transport: "stdio",
      url: null,
      command: "node",
      connected: false,
      credential: "none",
      reason: refusal as McpServer["reason"],
    };
    const { view } = renderConnection({ servers: [stdio] });
    expect(view.container.textContent).toContain(refusal);
    const labels = Array.from(view.container.querySelectorAll("button")).map(
      (known) => known.textContent?.trim() ?? "",
    );
    expect(labels).not.toContain(t("plugins.connection.useToken"));
    expect(labels).not.toContain(t("integrations.signIn"));
  });

  it("preserves in-progress token input across background mcp_list refreshes", async () => {
    const authNeeded: McpServer = {
      ...disconnected,
      reason: "auth_required",
    };
    const [servers, setServers] = createSignal<McpServer[]>([{ ...authNeeded }]);
    const onOAuthInfo = vi.fn(async () => oauthInfo());
    const view = render(() => (
      <PluginConnection
        servers={servers()}
        accountId="u1"
        isAdmin={true}
        busy={false}
        onSignIn={vi.fn(async () => {})}
        onConnect={vi.fn(async () => {})}
        onDisconnect={vi.fn(async () => {})}
        onRetry={vi.fn(async () => {})}
        onOAuthInfo={onOAuthInfo}
        onOAuthClientSet={vi.fn(async () => true)}
        onOAuthClientClear={vi.fn(async () => true)}
      />
    ));
    flush();

    await waitFor(() => expect(view.queryByLabelText(t("integrations.token"))).toBeTruthy());
    const input = element<HTMLInputElement>(view, 'input[name="connection_token_s1"]');
    flush(() => fireEvent.input(input, { target: { value: "ghp_in_progress_pat" } }));
    expect(input.value).toBe("ghp_in_progress_pat");

    // Simulate a background mcp_list refresh delivering a new array reference
    // with the same server ID and connection state.
    flush(() => setServers([{ ...authNeeded }]));
    expect(element<HTMLInputElement>(view, 'input[name="connection_token_s1"]').value).toBe(
      "ghp_in_progress_pat",
    );
    // The auto-expanded token form carries no redundant Use access token toggle.
    expect(maybeButton(view, t("plugins.connection.useToken"))).toBeNull();
  });
});

describe("PluginConnection priority, Gmail guidance, waiting, and layout", () => {
  const disconnected: McpServer = {
    ...server,
    connected: false,
    credential: "none",
  };

  it("offers GitHub's token form as the primary path when no OAuth app is configured", async () => {
    const github: McpServer = {
      ...disconnected,
      name: "mcp",
      url: "https://api.githubcopilot.com/mcp/",
      reason: "auth_required",
    };
    const { view } = renderConnection({
      servers: [github],
      packageName: "github",
      packageSource: "builtin://official",
    });
    await waitFor(() => expect(view.queryByLabelText(t("integrations.token"))).toBeTruthy());
    expect(view.queryByRole("button", { name: t("integrations.signIn") })).toBeNull();
    expect(maybeButton(view, t("plugins.connection.useToken"))).toBeNull();
    expect(button(view, t("integrations.connect")).className).toContain("btn--primary");
    expect(element<HTMLButtonElement>(view, '[data-oauth-toggle="s1"]').className).toContain(
      "btn--soft",
    );
    expect(
      view.getByRole("link", { name: t("plugins.connection.tokenGuide.githubLink") }),
    ).toBeTruthy();
    expect(primaryButtons(view.container)).toHaveLength(1);

    await openOAuth(view);
    const panel = element(view, '[data-oauth-settings="s1"]');
    expect(panel.textContent).toContain(t("plugins.connection.oauth.clientRequiredToken"));
    expect(panel.textContent).not.toContain(t("plugins.connection.useToken"));
  });

  it("promotes Sign in as the only primary action once GitHub's OAuth app is ready", async () => {
    const github: McpServer = {
      ...disconnected,
      name: "mcp",
      url: "https://api.githubcopilot.com/mcp/",
      reason: "auth_required",
    };
    const { view } = renderConnection({
      servers: [github],
      packageName: "github",
      packageSource: "builtin://official",
      onOAuthInfo: vi.fn(async () => oauthReadyInfo()),
    });
    await waitFor(() => expect(maybeButton(view, t("integrations.signIn"))).toBeTruthy());
    expect(button(view, t("integrations.signIn")).className).toContain("btn--primary");
    expect(button(view, t("plugins.connection.useToken")).className).toContain("btn--quiet");
    expect(primaryButtons(view.container)).toHaveLength(1);
    expect(view.queryByLabelText(t("integrations.token"))).toBeNull();
    expect(element<HTMLButtonElement>(view, '[data-oauth-toggle="s1"]').className).toContain(
      "btn--link",
    );
    const actions = element(view, "[data-connection-actions]");
    const secondary = element(view, "[data-connection-secondary]");
    expect(
      actions.compareDocumentPosition(secondary) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });

  it("keeps Linear's Sign in primary and its token entry secondary", async () => {
    const linear: McpServer = {
      ...disconnected,
      name: "mcp",
      url: "https://mcp.linear.app/mcp",
      reason: "auth_required",
    };
    const { view } = renderConnection({
      servers: [linear],
      packageName: "linear",
      packageSource: "builtin://official",
      onOAuthInfo: vi.fn(async () => ({
        ...oauthReadyInfo(),
        registration_supported: true,
      })),
    });
    await waitFor(() => expect(maybeButton(view, t("integrations.signIn"))).toBeTruthy());
    expect(button(view, t("integrations.signIn")).className).toContain("btn--primary");
    expect(button(view, t("plugins.connection.useToken")).className).toContain("btn--quiet");
    expect(view.queryByLabelText(t("integrations.token"))).toBeNull();
    expect(primaryButtons(view.container)).toHaveLength(1);
  });

  it("guides Gmail to configure an OAuth app without auto-opening an empty token field", async () => {
    const gmail: McpServer = {
      ...disconnected,
      name: "mcp",
      url: "https://gmailmcp.googleapis.com/mcp/v1self",
      reason: "auth_required",
    };
    const { view } = renderConnection({
      servers: [gmail],
      packageName: "gmail",
      packageSource: "builtin://official",
      onOAuthInfo: vi.fn(async () => oauthInfo()),
    });
    await waitFor(() =>
      expect(maybeButton(view, t("plugins.connection.configureOAuth"))).toBeTruthy(),
    );
    expect(view.queryByLabelText(t("integrations.token"))).toBeNull();
    expect(view.queryByRole("button", { name: t("integrations.signIn") })).toBeNull();
    expect(view.container.textContent).toContain(t("plugins.connection.oauth.gmailRequired"));
    const configure = button(view, t("plugins.connection.configureOAuth"));
    expect(configure.className).toContain("btn--primary");
    expect(configure.getAttribute("data-oauth-toggle")).toBe("s1");
    const manual = element<HTMLButtonElement>(view, '[data-token-manual="s1"]');
    expect(manual.className).toContain("btn--link");
    expect(manual.textContent?.trim()).toBe(t("plugins.connection.useToken"));
    expect(primaryButtons(element(view, "[data-connection-actions]"))).toHaveLength(1);

    flush(() => fireEvent.click(configure));
    await waitFor(() => expect(element(view, '[data-oauth-settings="s1"]')).toBeTruthy());
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s1"]').textContent).not.toContain(
        "Reading the OAuth settings",
      ),
    );
    expect(element(view, '[data-oauth-personal="s1"]')).toBeTruthy();
    expect(element(view, '[data-oauth-admin="s1"]')).toBeTruthy();
    const panel = element(view, '[data-oauth-settings="s1"]');
    expect(panel.textContent).toContain(t("plugins.connection.oauth.clientRequired"));
    expect(panel.textContent).not.toContain("personal access token");

    flush(() => fireEvent.click(manual));
    await waitFor(() => expect(view.queryByLabelText(t("integrations.token"))).toBeTruthy());
    expect(button(view, t("integrations.connect")).className).not.toContain("btn--primary");
    expect(primaryButtons(element(view, "[data-connection-actions]"))).toHaveLength(1);
  });

  it("guides OAuth-first plugins to configure an OAuth app without suggesting an access token", async () => {
    const fastmail: McpServer = {
      ...disconnected,
      name: "mcp",
      url: "https://fastmail.example/mcp",
      reason: "auth_required",
    };
    const { view } = renderConnection({
      servers: [fastmail],
      packageName: "fastmail",
      packageSource: "builtin://official",
      onOAuthInfo: vi.fn(async () => oauthInfo()),
    });
    await waitFor(() =>
      expect(maybeButton(view, t("plugins.connection.configureOAuth"))).toBeTruthy(),
    );
    expect(view.queryByLabelText(t("integrations.token"))).toBeNull();
    expect(view.container.textContent).toContain(t("plugins.connection.oauth.configureRequired"));
    expect(view.container.textContent).not.toContain(t("plugins.connection.tokenPreferredHint"));
    flush(() => fireEvent.click(button(view, t("plugins.connection.configureOAuth"))));
    await waitFor(() => expect(element(view, '[data-oauth-settings="s1"]')).toBeTruthy());
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s1"]').textContent).not.toContain(
        "Reading the OAuth settings",
      ),
    );
    const panel = element(view, '[data-oauth-settings="s1"]');
    expect(panel.textContent).toContain(t("plugins.connection.oauth.clientRequired"));
    expect(panel.textContent).not.toContain("personal access token");
    expect(panel.textContent).not.toContain(t("plugins.connection.useToken"));
  });

  it("hides a single server's machine name only on a plugin detail page", () => {
    const named: McpServer = { ...server, name: "mcp" };
    const detail = renderConnection({
      servers: [named],
      packageName: "gmail",
      packageSource: "builtin://official",
    });
    expect(detail.view.container.querySelector("[data-connection-head] h3")).toBeNull();
    cleanup();

    const direct = renderConnection({ servers: [named] });
    expect(element(direct.view, "[data-connection-head] h3").textContent).toBe("mcp");
    cleanup();

    const multi = renderConnection({
      servers: [named, { ...named, server: "s2", name: "other" }],
      packageName: "reports",
      packageSource: "https://example.com/reports",
    });
    expect(multi.view.container.querySelectorAll("[data-connection-head] h3")).toHaveLength(2);
  });

  it("shows an in-place running status and fallback link while browser sign-in polls", () => {
    const onCancelSignIn = vi.fn();
    const url = "https://auth.example.com/start";
    const { view } = renderConnection({
      servers: [server],
      signingInServer: "s1",
      signingInUrl: url,
      signInFallback: url,
      onCancelSignIn,
    });
    const row = element(view, '[data-connection-server="s1"]');
    const waiting = row.querySelector<HTMLElement>('[data-sign-in-waiting="s1"]');
    if (!waiting) throw new Error("no in-place sign-in waiting state");
    expect(waiting.querySelector('[role="status"]')?.textContent).toContain(
      t("plugins.connection.waiting"),
    );
    const reopen = waiting.querySelector<HTMLAnchorElement>("a");
    expect(reopen?.getAttribute("href")).toBe(url);
    expect(reopen?.textContent?.trim()).toBe(t("plugins.connection.reopen"));
    const fallback = row.querySelector<HTMLElement>("[data-sign-in-fallback]");
    expect(fallback?.getAttribute("role")).toBe("status");
    expect(fallback?.querySelector("a")?.getAttribute("href")).toBe(url);
    expect(maybeButton(view, t("plugins.connection.signInAgain"))).toBeNull();
    expect(
      maybeButton(view, t("plugins.connection.disconnectNamed", { name: "Search" })),
    ).toBeNull();
    flush(() => fireEvent.click(button(view, t("common.cancel"))));
    expect(onCancelSignIn).toHaveBeenCalledWith("s1");
  });

  it("holds the action area in a light loading state until the first OAuth probe returns", async () => {
    const authNeeded: McpServer = {
      ...disconnected,
      credential: "user",
      reason: "auth_required",
    };
    let resolveProbe!: (value: ServerOAuthInfo | null) => void;
    const onOAuthInfo = vi.fn(
      () =>
        new Promise<ServerOAuthInfo | null>((resolve) => {
          resolveProbe = resolve;
        }),
    );
    const { view } = renderConnection({ servers: [authNeeded], onOAuthInfo });
    expect(element(view, '[data-oauth-probing="s1"]').textContent).toBe(
      t("plugins.connection.checking"),
    );
    expect(maybeButton(view, t("integrations.signIn"))).toBeNull();
    expect(
      maybeButton(view, t("plugins.connection.disconnectNamed", { name: "Search" })),
    ).toBeNull();
    expect(view.queryByLabelText(t("integrations.token"))).toBeNull();
    resolveProbe(oauthInfo());
    await waitFor(() => expect(view.queryByLabelText(t("integrations.token"))).toBeTruthy());
    expect(maybeButton(view, t("integrations.signIn"))).toBeNull();
    expect(
      maybeButton(view, t("plugins.connection.disconnectNamed", { name: "Search" })),
    ).toBeTruthy();
  });

  it("orders status, actions, token form, and OAuth settings as a vertical flow on a phone", async () => {
    stubMatchMedia({ width: 390 });
    const { view } = renderConnection({
      servers: [{ ...server, credential: "none" }],
      packageName: "github",
      packageSource: "builtin://official",
    });
    flush(() => fireEvent.click(button(view, t("plugins.connection.useToken"))));
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, '[data-oauth-toggle="s1"]')));
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s1"]').textContent).not.toContain(
        "Reading the OAuth settings",
      ),
    );
    const row = element(view, '[data-connection-server="s1"]');
    const head = row.querySelector<HTMLElement>("[data-connection-head]");
    const actions = row.querySelector<HTMLElement>("[data-connection-actions]");
    const token = row.querySelector<HTMLElement>("[data-connection-token]");
    const oauth = row.querySelector<HTMLElement>('[data-oauth-settings="s1"]');
    if (!head || !actions || !token || !oauth) throw new Error("missing connection region");
    expect(head.compareDocumentPosition(actions) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(actions.compareDocumentPosition(token) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(token.compareDocumentPosition(oauth) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(row.contains(oauth)).toBe(true);
  });
});
