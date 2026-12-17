import { createEffect, createSignal, For, Show } from "solid-js";
import type { McpServer } from "@/shared/api";
import { t } from "@/shared/i18n";
import { createCopyFeedback, selectElementText } from "@/shared/lib/copyFeedback";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import Switch from "@/shared/ui/Switch";
import type { OAuthAuthMethod, ServerOAuthInfo } from "../model/library";
import { serverConnection } from "../model/selectors";
import ConnectionMark from "./ConnectionMark";

export interface PluginConnectionProps {
  servers: McpServer[];
  accountId: string;
  isAdmin: boolean;
  members: number;
  busy: boolean;
  scope: "space" | "user";
  onScopeChange: (scope: "space" | "user") => void;
  onSignIn: (server: string, scope: "space" | "user") => Promise<void>;
  onConnect: (server: string, token: string, scope: "space" | "user") => Promise<void>;
  onRetry: (server: string) => Promise<void>;
  onOAuthInfo: (server: string, refresh?: boolean) => Promise<ServerOAuthInfo | null>;
  onOAuthClientSet: (
    server: string,
    clientId: string,
    clientSecret: string | null,
    scopes: string | null,
    authMethod: OAuthAuthMethod,
    sendResource: boolean,
  ) => Promise<boolean>;
  onOAuthClientClear: (server: string) => Promise<boolean>;
}

function run(action: () => Promise<void>) {
  void action().catch(() => undefined);
}

function authMethodLabel(method: OAuthAuthMethod): string {
  if (method === "none") return t("plugins.connection.oauth.method.none");
  if (method === "client_secret_post") return t("plugins.connection.oauth.method.post");
  return t("plugins.connection.oauth.method.basic");
}

// A package's MCP connections. Every signed-in member may attach their own
// credential; only an Admin in a multi-member Space chooses Space access. The
// OAuth client an HTTP server signs in with is Admin-only, and it stays folded
// so the one-button sign-in remains the surface everyone reads.
export default function PluginConnection(props: PluginConnectionProps) {
  const [connecting, setConnecting] = createSignal<string | null>(null);
  const [token, setToken] = createSignal("");
  const [oauthOpen, setOAuthOpen] = createSignal<string | null>(null);
  const [oauthInfo, setOAuthInfo] = createSignal<ServerOAuthInfo | null>(null);
  const [oauthLoading, setOAuthLoading] = createSignal(false);
  const [oauthClientId, setOAuthClientId] = createSignal("");
  const [oauthSecret, setOAuthSecret] = createSignal("");
  const [oauthScopes, setOAuthScopes] = createSignal("");
  const [oauthAuthMethod, setOAuthAuthMethod] =
    createSignal<OAuthAuthMethod>("client_secret_basic");
  const [oauthSendResource, setOAuthSendResource] = createSignal(true);
  const [clearArmed, setClearArmed] = createSignal(false);
  let redirectCode: HTMLElement | undefined;
  const copyFeedback = createCopyFeedback({
    resetOnFail: false,
    fallbackElement: () => redirectCode,
  });
  const canChooseScope = () =>
    props.isAdmin && props.servers.some((server) => server.scope === "space");
  const connectionScope = (server: McpServer): "space" | "user" =>
    server.scope === "space" && canChooseScope() ? props.scope : "user";
  const personal = (server: McpServer) =>
    server.credential === "user" || server.credential === "space-and-user";
  const connectable = (server: McpServer) =>
    server.scope === "space" || server.by === props.accountId;
  const http = (server: McpServer) => server.transport !== "stdio" && server.url !== null;
  // The Admin configures Space servers; a personal server's owner configures
  // its client, matching the command's authority.
  const oauthSettings = (server: McpServer) =>
    (props.isAdmin || (server.scope === "user" && server.by === props.accountId)) && http(server);
  // A sign-in can only start when discovery registers the client, an Admin
  // configured one, or the server accepts a Client ID Metadata Document on a
  // public HTTPS origin. Until the settings are read the hint stays away.
  const needsClient = (server: string) => {
    const info = oauthInfo();
    return (
      oauthOpen() === server &&
      !oauthLoading() &&
      info !== null &&
      !info.sign_in_ready &&
      info.reason === "client_required"
    );
  };
  // A confidential client needs its secret submitted with every save: the
  // Space stores the whole configuration at once, so an empty field is a
  // public client, never "keep the stored secret".
  const needsSecret = () => oauthAuthMethod() !== "none" && oauthSecret() === "";

  createEffect(
    () => props.servers,
    () => {
      setConnecting(null);
      setToken("");
    },
  );

  function toggle(server: string) {
    if (props.busy) return;
    setToken("");
    setConnecting((current) => (current === server ? null : server));
  }

  async function connect(event: SubmitEvent, server: McpServer) {
    event.preventDefault();
    if (props.busy || token() === "") return;
    const credential = token();
    setToken("");
    try {
      await props.onConnect(server.server, credential, connectionScope(server));
    } finally {
      setConnecting(null);
    }
  }

  function toggleOAuth(server: McpServer) {
    if (props.busy) return;
    copyFeedback.reset();
    const open = oauthOpen() === server.server;
    setOAuthOpen(open ? null : server.server);
    setClearArmed(false);
    setOAuthSecret("");
    setOAuthInfo(null);
    if (open) {
      setOAuthLoading(false);
      return;
    }
    setOAuthLoading(true);
    setOAuthClientId(server.oauth_client?.client_id ?? "");
    setOAuthScopes(server.oauth_client?.scopes ?? "");
    setOAuthAuthMethod(server.oauth_client?.auth_method ?? "client_secret_basic");
    setOAuthSendResource(server.oauth_client?.send_resource ?? true);
    void loadOAuthInfo(server.server);
  }

  async function loadOAuthInfo(server: string, refresh = false): Promise<void> {
    setOAuthLoading(true);
    try {
      const info = await props.onOAuthInfo(server, refresh);
      if (oauthOpen() === server) setOAuthInfo(info);
    } catch {
      // The model reports the reason and this panel shows its fixed fallback.
      if (oauthOpen() === server) setOAuthInfo(null);
    } finally {
      if (oauthOpen() === server) setOAuthLoading(false);
    }
  }

  async function saveOAuth(event: SubmitEvent, server: McpServer) {
    event.preventDefault();
    if (props.busy) return;
    const clientId = oauthClientId().trim();
    if (clientId === "") return;
    if (needsSecret()) return;
    const secret = oauthSecret();
    const scopes = oauthScopes().trim();
    const authMethod = oauthAuthMethod();
    const sendResource = oauthSendResource();
    // The secret never outlives the submit: no signal keeps it, so no retry,
    // re-render, or later read can show it again.
    setOAuthSecret("");
    const saved = await props.onOAuthClientSet(
      server.server,
      clientId,
      secret === "" ? null : secret,
      scopes === "" ? null : scopes,
      authMethod,
      sendResource,
    );
    if (!saved) return;
    setOAuthClientId("");
    setOAuthScopes("");
    setOAuthAuthMethod("client_secret_basic");
    setOAuthSendResource(true);
    void loadOAuthInfo(server.server, true);
  }

  async function clearOAuth(server: McpServer): Promise<void> {
    if (props.busy) return;
    const cleared = await props.onOAuthClientClear(server.server);
    if (!cleared) return;
    setClearArmed(false);
    setOAuthSecret("");
    setOAuthClientId("");
    setOAuthScopes("");
    setOAuthAuthMethod("client_secret_basic");
    setOAuthSendResource(true);
    void loadOAuthInfo(server.server, true);
  }

  function chooseAuthMethod(method: OAuthAuthMethod) {
    setOAuthAuthMethod(method);
    if (method === "none") setOAuthSecret("");
  }

  function secretHint(): string {
    return needsSecret()
      ? t("plugins.connection.oauth.secretRequired")
      : t("plugins.connection.oauth.clientSecretHint");
  }

  function selectRedirect() {
    selectElementText(redirectCode);
  }

  return (
    <div class="plugin-connections">
      <Show when={canChooseScope()}>
        <div class="field plugin-connections__scope">
          <span class="field__label">{t("plugins.connection.scope")}</span>
          <SegmentedControl<"space" | "user">
            label={t("plugins.connection.scope")}
            value={props.scope}
            disabled={props.busy}
            items={[
              { value: "space", label: t("plugins.connection.scope.space") },
              { value: "user", label: t("plugins.connection.scope.user") },
            ]}
            onChange={(next) => {
              setToken("");
              setConnecting(null);
              props.onScopeChange(next);
            }}
          />
        </div>
      </Show>
      <For each={props.servers}>
        {(server) => (
          <>
            <div class="library__row" data-connection-server={server.server}>
              <div class="library__server">
                <div class="library__name">
                  <h3>{server.name}</h3>
                  <ConnectionMark
                    state={() => (server.connected ? "connected" : serverConnection(server))}
                  />
                </div>
                <Show when={!server.connected}>
                  <p class="library__description">
                    {server.reason === "auth_required"
                      ? t("plugins.connection.authHint")
                      : server.reason === "unreachable" || server.reason === "failed"
                        ? t("plugins.connection.failedHint")
                        : t("plugins.connection.notConnectedHint")}
                  </p>
                </Show>
                <Show when={props.members > 1}>
                  <div class="fact">
                    <span class="fact__label">{t("integrations.connectedBy")}</span>
                    <span class="fact__value">
                      {server.by === props.accountId
                        ? t("integrations.you")
                        : (server.by_name ?? server.by)}
                    </span>
                  </div>
                </Show>
                <Show when={connecting() === server.server}>
                  <form
                    class="plugin-connections__token"
                    onSubmit={(event) => void connect(event, server)}
                  >
                    <label class="field">
                      <span class="field__label">{t("integrations.token")}</span>
                      <input
                        ref={(input) => queueMicrotask(() => input.focus())}
                        class="input"
                        name={`connection_token_${server.server}`}
                        type="password"
                        autocomplete="off"
                        value={token()}
                        onInput={(event) => setToken(event.currentTarget.value)}
                      />
                    </label>
                    <button
                      class="btn btn--quiet"
                      type="submit"
                      disabled={props.busy || token() === ""}
                    >
                      {personal(server)
                        ? t("integrations.replaceCredential")
                        : t("integrations.connect")}
                    </button>
                  </form>
                </Show>
              </div>
              <div class="library__actions">
                <Show
                  when={
                    connectable(server) &&
                    http(server) &&
                    (!server.connected ||
                      (server.scope === "space" && !personal(server) && !props.isAdmin))
                  }
                >
                  <button
                    class="btn btn--quiet btn--sm"
                    type="button"
                    disabled={props.busy}
                    onClick={() =>
                      run(() => props.onSignIn(server.server, connectionScope(server)))
                    }
                  >
                    {server.connected && !personal(server)
                      ? t("plugins.connection.useMyAccount")
                      : personal(server)
                        ? t("plugins.connection.signInAgain")
                        : t("integrations.signIn")}
                  </button>
                </Show>
                <Show
                  when={
                    connectable(server) &&
                    !server.connected &&
                    (server.reason === "unreachable" || server.reason === "failed")
                  }
                >
                  <button
                    class="btn btn--quiet btn--sm"
                    type="button"
                    disabled={props.busy}
                    onClick={() => run(() => props.onRetry(server.server))}
                  >
                    {t("common.retry")}
                  </button>
                </Show>
                <Show when={connectable(server)}>
                  <button
                    class="btn btn--quiet btn--sm"
                    type="button"
                    aria-expanded={connecting() === server.server ? "true" : "false"}
                    disabled={props.busy}
                    onClick={() => toggle(server.server)}
                  >
                    {personal(server)
                      ? t("integrations.replaceCredential")
                      : t("plugins.connection.useToken")}
                  </button>
                </Show>
                <Show when={oauthSettings(server)}>
                  <button
                    class="btn btn--quiet btn--sm"
                    type="button"
                    aria-expanded={oauthOpen() === server.server ? "true" : "false"}
                    aria-controls={`oauth-client-settings-${server.server}`}
                    data-oauth-toggle={server.server}
                    disabled={props.busy}
                    onClick={() => toggleOAuth(server)}
                  >
                    {t("plugins.connection.oauth.title")}
                  </button>
                </Show>
              </div>
            </div>
            <Show when={oauthSettings(server) && oauthOpen() === server.server}>
              <section
                class="plugin-connections__oauth"
                id={`oauth-client-settings-${server.server}`}
                data-oauth-settings={server.server}
                aria-label={t("plugins.connection.oauth.titleNamed", { name: server.name })}
              >
                <Show when={needsClient(server.server)}>
                  <p class="field__hint field__hint--warn" role="status">
                    {t("plugins.connection.oauth.clientRequired")}
                  </p>
                </Show>
                <Show
                  when={server.oauth_client}
                  fallback={<p class="field__hint">{t("plugins.connection.oauth.noClient")}</p>}
                >
                  {(client) => (
                    <div class="facts plugin-connections__oauth-facts">
                      <div class="fact">
                        <span class="fact__label">{t("plugins.connection.oauth.clientId")}</span>
                        <span class="fact__value mono">{client().client_id}</span>
                      </div>
                      <div class="fact">
                        <span class="fact__label">
                          {t("plugins.connection.oauth.clientSecret")}
                        </span>
                        <span class="fact__value">
                          {client().has_secret
                            ? t("plugins.connection.oauth.secretSet")
                            : t("plugins.connection.oauth.secretNone")}
                        </span>
                      </div>
                      <div class="fact">
                        <span class="fact__label">{t("plugins.connection.oauth.authMethod")}</span>
                        <span class="fact__value">{authMethodLabel(client().auth_method)}</span>
                      </div>
                      <div class="fact">
                        <span class="fact__label">{t("plugins.connection.oauth.resource")}</span>
                        <span class="fact__value">
                          {client().send_resource
                            ? t("plugins.connection.oauth.resource.sent")
                            : t("plugins.connection.oauth.resource.notSent")}
                        </span>
                      </div>
                      <div class="fact">
                        <span class="fact__label">{t("plugins.connection.oauth.scopes")}</span>
                        <span class="fact__value mono">
                          {client().scopes ?? t("plugins.connection.oauth.scopesDiscovery")}
                        </span>
                      </div>
                      <div class="fact">
                        <span class="fact__label">{t("plugins.connection.oauth.source")}</span>
                        <span class="fact__value">
                          {client().source === "deployment"
                            ? t("plugins.connection.oauth.source.deployment")
                            : t("plugins.connection.oauth.source.space")}
                        </span>
                      </div>
                    </div>
                  )}
                </Show>
                <Show when={server.oauth_client?.source === "deployment"}>
                  <p class="field__hint">{t("plugins.connection.oauth.deploymentNote")}</p>
                </Show>
                <div class="plugin-connections__oauth-redirect">
                  <span class="field__label">{t("plugins.connection.oauth.redirectUri")}</span>
                  <Show
                    when={!oauthLoading()}
                    fallback={
                      <p class="field__hint" role="status">
                        {t("plugins.connection.oauth.loading")}
                      </p>
                    }
                  >
                    <Show
                      when={oauthInfo()}
                      fallback={
                        <p class="field__hint" role="status">
                          {t("plugins.connection.oauth.infoFailed")}
                        </p>
                      }
                    >
                      {(info) => (
                        <>
                          <div class="plugin-connections__oauth-copy">
                            <code
                              ref={(element) => {
                                redirectCode = element;
                              }}
                              class="plugin-connections__oauth-uri mono"
                              tabindex="0"
                              onClick={selectRedirect}
                              onKeyDown={(event) => {
                                if (event.key !== "Enter" && event.key !== " ") return;
                                event.preventDefault();
                                selectRedirect();
                              }}
                            >
                              {info().redirect_uri}
                            </code>
                            <button
                              class="btn btn--quiet btn--sm"
                              type="button"
                              disabled={copyFeedback.state() === "working"}
                              onClick={() => void copyFeedback.copy(info().redirect_uri)}
                            >
                              {copyFeedback.state() === "working"
                                ? t("common.working")
                                : copyFeedback.state() === "copied"
                                  ? t("plugins.connection.oauth.copied")
                                  : t("plugins.connection.oauth.copy")}
                            </button>
                          </div>
                          <Show
                            when={
                              copyFeedback.state() === "copied" || copyFeedback.state() === "failed"
                            }
                          >
                            <span
                              class="field__hint"
                              role="status"
                              aria-live="polite"
                              data-copy-state={copyFeedback.state()}
                            >
                              {copyFeedback.state() === "copied"
                                ? t("plugins.connection.oauth.copied")
                                : t("plugins.connection.oauth.copyFailed")}
                            </span>
                          </Show>
                        </>
                      )}
                    </Show>
                  </Show>
                </div>
                <form
                  class="plugin-connections__oauth-form"
                  data-form={`oauth-client-${server.server}`}
                  onSubmit={(event) => void saveOAuth(event, server)}
                >
                  <div class="field-row">
                    <label class="field">
                      <span class="field__label">{t("plugins.connection.oauth.clientId")}</span>
                      <input
                        class="input"
                        name={`oauth_client_id_${server.server}`}
                        autocomplete="off"
                        value={oauthClientId()}
                        onInput={(event) => setOAuthClientId(event.currentTarget.value)}
                      />
                    </label>
                    <label class="field">
                      <span class="field__label">{t("plugins.connection.oauth.clientSecret")}</span>
                      <input
                        class="input"
                        name={`oauth_client_secret_${server.server}`}
                        type="password"
                        autocomplete="off"
                        disabled={oauthAuthMethod() === "none"}
                        value={oauthSecret()}
                        onInput={(event) => setOAuthSecret(event.currentTarget.value)}
                      />
                      <span class={needsSecret() ? "field__hint field__hint--warn" : "field__hint"}>
                        {secretHint()}
                      </span>
                    </label>
                  </div>
                  <div class="field">
                    <span class="field__label">{t("plugins.connection.oauth.authMethod")}</span>
                    <SegmentedControl<OAuthAuthMethod>
                      label={t("plugins.connection.oauth.authMethod")}
                      value={oauthAuthMethod()}
                      disabled={props.busy}
                      items={[
                        {
                          value: "none",
                          label: t("plugins.connection.oauth.method.short.none"),
                        },
                        {
                          value: "client_secret_basic",
                          label: t("plugins.connection.oauth.method.short.basic"),
                        },
                        {
                          value: "client_secret_post",
                          label: t("plugins.connection.oauth.method.short.post"),
                        },
                      ]}
                      onChange={chooseAuthMethod}
                    />
                    <span class="field__hint">{t("plugins.connection.oauth.authMethodHint")}</span>
                  </div>
                  <div class="field">
                    <span class="field__label">{t("plugins.connection.oauth.sendResource")}</span>
                    <Switch
                      checked={oauthSendResource()}
                      disabled={props.busy}
                      ariaLabel={t("plugins.connection.oauth.sendResource")}
                      onChange={setOAuthSendResource}
                    />
                    <span class="field__hint">
                      {t("plugins.connection.oauth.sendResourceHint")}
                    </span>
                  </div>
                  <label class="field">
                    <span class="field__label">{t("plugins.connection.oauth.scopes")}</span>
                    <input
                      class="input"
                      name={`oauth_client_scopes_${server.server}`}
                      autocomplete="off"
                      value={oauthScopes()}
                      onInput={(event) => setOAuthScopes(event.currentTarget.value)}
                    />
                    <span class="field__hint">{t("plugins.connection.oauth.scopesHint")}</span>
                  </label>
                  <div class="plugin-connections__oauth-actions">
                    <button
                      class="btn btn--quiet"
                      type="submit"
                      disabled={props.busy || oauthClientId().trim() === "" || needsSecret()}
                    >
                      {props.busy ? t("common.working") : t("plugins.connection.oauth.save")}
                    </button>
                    <Show when={server.oauth_client?.source === "space"}>
                      <InlineConfirm
                        armed={clearArmed()}
                        label={t("plugins.connection.oauth.clear")}
                        ariaLabel={t("plugins.connection.oauth.clearNamed", {
                          name: server.name,
                        })}
                        confirmLabel={t("plugins.connection.oauth.clear")}
                        hint={t("plugins.connection.oauth.clearHint")}
                        disabled={props.busy}
                        actionClass="btn btn--quiet btn--sm"
                        onArm={() => setClearArmed(true)}
                        onCancel={() => setClearArmed(false)}
                        onConfirm={async () => {
                          await clearOAuth(server);
                        }}
                      />
                    </Show>
                  </div>
                </form>
              </section>
            </Show>
          </>
        )}
      </For>
    </div>
  );
}
