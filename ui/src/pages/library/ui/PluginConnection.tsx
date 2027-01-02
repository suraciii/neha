import { createEffect, createSignal, For, onCleanup, Show, untrack } from "solid-js";
import type { McpServer } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import CopyableValue from "@/shared/ui/CopyableValue";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PasswordInput from "@/shared/ui/PasswordInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import type { OAuthAuthMethod, ServerOAuthInfo } from "../model/library";
import { serverConnection } from "../model/selectors";
import ConnectionMark from "./ConnectionMark";

export interface PluginConnectionProps {
  servers: McpServer[];
  accountId: string;
  isAdmin: boolean;
  members: number;
  // A one-person Local Deployment has no Space to share a credential with, so
  // its connections always use the reader's own credentials.
  soloLocal?: boolean;
  /** Package identifier and source when rendered inside a plugin detail page. */
  packageName?: string;
  packageSource?: string;
  busy: boolean;
  scope: "space" | "user";
  onScopeChange: (scope: "space" | "user") => void;
  onSignIn: (server: string, scope: "space" | "user") => Promise<void>;
  onConnect: (server: string, token: string, scope: "space" | "user") => Promise<void>;
  onRetry: (server: string) => Promise<void>;
  onOAuthInfo: (
    server: string,
    refresh?: boolean,
    silent?: boolean,
  ) => Promise<ServerOAuthInfo | null>;
  onOAuthClientSet: (
    server: string,
    scope: "user" | "space",
    clientId: string,
    clientSecret: string | null,
    scopes: string | null,
    authMethod: OAuthAuthMethod,
    sendResource: boolean,
  ) => Promise<boolean>;
  onOAuthClientClear: (server: string, scope: "user" | "space") => Promise<boolean>;
  /** Receives the latest silent OAuth probe result per server, when the parent
   * shares it with another section on the page. */
  onOAuthProbe?: (server: string, info: ServerOAuthInfo | null) => void;
}

type OAuthClientTarget = "user" | "space";
type OAuthClientView = NonNullable<McpServer["oauth_client"]>;

function run(action: () => Promise<void>) {
  void action().catch(() => undefined);
}

function authMethodLabel(method: OAuthAuthMethod): string {
  if (method === "none") return t("plugins.connection.oauth.method.none");
  if (method === "client_secret_post") return t("plugins.connection.oauth.method.post");
  return t("plugins.connection.oauth.method.basic");
}

function sourceLabel(source: OAuthClientView["source"]): string {
  if (source === "deployment") return t("plugins.connection.oauth.source.deployment");
  if (source === "user") return t("plugins.connection.oauth.source.user");
  return t("plugins.connection.oauth.source.space");
}

function OAuthClientFacts(props: { client: OAuthClientView }) {
  return (
    <div class="facts plugin-connections__oauth-facts">
      <div class="fact">
        <span class="fact__label">{t("plugins.connection.oauth.clientId")}</span>
        <span class="fact__value mono">{props.client.client_id}</span>
      </div>
      <div class="fact">
        <span class="fact__label">{t("plugins.connection.oauth.clientSecret")}</span>
        <span class="fact__value">
          {props.client.has_secret
            ? t("plugins.connection.oauth.secretSet")
            : t("plugins.connection.oauth.secretNone")}
        </span>
      </div>
      <div class="fact">
        <span class="fact__label">{t("plugins.connection.oauth.authMethod")}</span>
        <span class="fact__value">{authMethodLabel(props.client.auth_method)}</span>
      </div>
      <div class="fact">
        <span class="fact__label">{t("plugins.connection.oauth.resource")}</span>
        <span class="fact__value">
          {props.client.send_resource
            ? t("plugins.connection.oauth.resource.sent")
            : t("plugins.connection.oauth.resource.notSent")}
        </span>
      </div>
      <div class="fact">
        <span class="fact__label">{t("plugins.connection.oauth.scopes")}</span>
        <span class="fact__value mono">
          {props.client.scopes ?? t("plugins.connection.oauth.scopesDiscovery")}
        </span>
      </div>
      <div class="fact">
        <span class="fact__label">{t("plugins.connection.oauth.source")}</span>
        <span class="fact__value">{sourceLabel(props.client.source)}</span>
      </div>
    </div>
  );
}

interface OAuthDraftState {
  clientId: string;
  secret: string;
  scopes: string;
  authMethod: OAuthAuthMethod;
  sendResource: boolean;
  interacted: boolean;
  clearArmed: boolean;
}

function initialOAuthDraft(client: OAuthClientView | undefined): OAuthDraftState {
  return {
    clientId: client?.client_id ?? "",
    secret: "",
    scopes: client?.scopes ?? "",
    authMethod: client?.auth_method ?? "client_secret_basic",
    sendResource: client?.send_resource ?? true,
    interacted: false,
    clearArmed: false,
  };
}

interface OAuthClientEditorProps {
  server: McpServer;
  target: OAuthClientTarget;
  busy: boolean;
  namePrefix: string;
  saveLabel: string;
  clearLabel: string;
  clearAriaLabel: string;
  clearHint: string;
  showClear: boolean;
  draft: () => OAuthDraftState;
  onDraft: (patch: Partial<OAuthDraftState>) => void;
  onResetDraft: () => void;
  onOAuthClientSet: PluginConnectionProps["onOAuthClientSet"];
  onOAuthClientClear: PluginConnectionProps["onOAuthClientClear"];
  onSaved: () => void;
}

function OAuthClientEditor(props: OAuthClientEditorProps) {
  const draft = () => props.draft();
  const clientId = () => draft().clientId;
  const secret = () => draft().secret;
  const scopes = () => draft().scopes;
  const authMethod = () => draft().authMethod;
  const sendResource = () => draft().sendResource;
  // A fresh form keeps its hint neutral until the reader edits or submits it:
  // the default confidential method must not read as an error before they act.
  const interacted = () => draft().interacted;
  const clearArmed = () => draft().clearArmed;
  // A confidential client needs its secret submitted with every save: the
  // Space stores the whole configuration at once, so an empty field is a
  // public client, never "keep the stored secret".
  const needsSecret = () => authMethod() !== "none" && secret() === "";
  // While a save is in flight the secret field is intentionally empty, so the
  // prompt waits for the answer instead of flickering during the request.
  const showSecretRequired = () => !props.busy && needsSecret() && interacted();
  const secretHint = () =>
    showSecretRequired()
      ? t("plugins.connection.oauth.secretRequired")
      : t("plugins.connection.oauth.clientSecretHint");

  function chooseAuthMethod(method: OAuthAuthMethod) {
    props.onDraft({
      interacted: true,
      authMethod: method,
      ...(method === "none" ? { secret: "" } : {}),
    });
  }

  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (props.busy) return;
    props.onDraft({ interacted: true });
    const value = clientId().trim();
    if (value === "" || needsSecret()) return;
    const clientSecret = secret();
    const scopeList = scopes().trim();
    const method = authMethod();
    const send = sendResource();
    // The secret never outlives the submit: no signal keeps it, so no retry,
    // re-render, or later read can show it again.
    props.onDraft({ secret: "" });
    const saved = await props.onOAuthClientSet(
      props.server.server,
      props.target,
      value,
      clientSecret === "" ? null : clientSecret,
      scopeList === "" ? null : scopeList,
      method,
      send,
    );
    if (!saved) return;
    props.onResetDraft();
    props.onSaved();
  }

  async function clear(): Promise<void> {
    if (props.busy) return;
    const cleared = await props.onOAuthClientClear(props.server.server, props.target);
    if (!cleared) return;
    props.onResetDraft();
    props.onSaved();
  }

  return (
    <form
      class="plugin-connections__oauth-form"
      data-form={`${props.namePrefix}-client-${props.server.server}`}
      onSubmit={(event) => void save(event)}
    >
      <div class="field-row">
        <Field label={t("plugins.connection.oauth.clientId")}>
          <Input
            name={`${props.namePrefix}_client_id_${props.server.server}`}
            autocomplete="off"
            value={clientId()}
            onInput={(event) => {
              props.onDraft({ interacted: true, clientId: event.currentTarget.value });
            }}
          />
        </Field>
        <Field
          label={t("plugins.connection.oauth.clientSecret")}
          hint={secretHint()}
          hintWarn={showSecretRequired()}
        >
          <PasswordInput
            name={`${props.namePrefix}_client_secret_${props.server.server}`}
            autocomplete="off"
            disabled={authMethod() === "none"}
            value={secret()}
            onInput={(event) => {
              props.onDraft({ interacted: true, secret: event.currentTarget.value });
            }}
            showLabel={t("common.showSecret")}
            hideLabel={t("common.hideSecret")}
          />
        </Field>
      </div>
      <Field
        label={t("plugins.connection.oauth.authMethod")}
        hint={t("plugins.connection.oauth.authMethodHint")}
      >
        <SegmentedControl<OAuthAuthMethod>
          label={t("plugins.connection.oauth.authMethod")}
          value={authMethod()}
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
      </Field>
      <Field hint={t("plugins.connection.oauth.sendResourceHint")}>
        <Checkbox
          name={`${props.namePrefix}_client_send_resource_${props.server.server}`}
          checked={sendResource()}
          disabled={props.busy}
          ariaLabel={t("plugins.connection.oauth.sendResource")}
          onChange={(checked) => {
            props.onDraft({ interacted: true, sendResource: checked });
          }}
        >
          <span>{t("plugins.connection.oauth.sendResource")}</span>
        </Checkbox>
      </Field>
      <Field
        label={t("plugins.connection.oauth.scopes")}
        hint={t("plugins.connection.oauth.scopesHint")}
      >
        <Input
          name={`${props.namePrefix}_client_scopes_${props.server.server}`}
          autocomplete="off"
          value={scopes()}
          onInput={(event) => {
            props.onDraft({ interacted: true, scopes: event.currentTarget.value });
          }}
        />
      </Field>
      <div class="plugin-connections__oauth-actions">
        <Button
          variant="primary"
          size="sm"
          type="submit"
          disabled={props.busy || clientId().trim() === "" || needsSecret()}
        >
          {props.busy ? t("common.working") : props.saveLabel}
        </Button>
        <Show when={props.showClear}>
          <InlineConfirm
            armed={clearArmed()}
            label={props.clearLabel}
            ariaLabel={props.clearAriaLabel}
            confirmLabel={props.clearLabel}
            hint={props.clearHint}
            disabled={props.busy}
            actionSize="sm"
            onArm={() => props.onDraft({ clearArmed: true })}
            onCancel={() => props.onDraft({ clearArmed: false })}
            onConfirm={async () => {
              await clear();
            }}
          />
        </Show>
      </div>
    </form>
  );
}

const BUILTIN_TOKEN_GUIDANCE: Readonly<
  Record<string, { hintKey: MessageKey; linkLabelKey: MessageKey; url: string }>
> = {
  github: {
    hintKey: "plugins.connection.tokenGuide.github",
    linkLabelKey: "plugins.connection.tokenGuide.githubLink",
    url: "https://github.com/settings/personal-access-tokens/new",
  },
};

const GITHUB_OAUTH_APP_URL = "https://github.com/settings/developers";
const GITHUB_OAUTH_SCOPES = "repo read:user";
const GITHUB_OAUTH_OFFLINE_SCOPE = "offline_access";

/** Whether OAuth discovery says a server needs a preconfigured client, so an
 * access token is the working way to connect until one is configured. */
export function oauthTokenPreferred(server: McpServer, info: ServerOAuthInfo | undefined): boolean {
  if (
    server.connected ||
    server.reason !== "auth_required" ||
    server.transport === "stdio" ||
    server.url === null
  ) {
    return false;
  }
  return info !== undefined && !info.sign_in_ready && info.reason === "client_required";
}

// A package's MCP connections. Every signed-in member may attach their own
// credential and configure their own OAuth app on a Space server; only an
// Admin in a multi-member Space chooses Space access or configures the shared
// Space OAuth app, which stays in a folded admin section. A one-person Local
// Deployment never offers that choice.
export default function PluginConnection(props: PluginConnectionProps) {
  const [connecting, setConnecting] = createSignal<string | null>(null);
  const [token, setToken] = createSignal("");
  const [oauthOpen, setOAuthOpen] = createSignal<string | null>(null);
  const [adminOAuthOpen, setAdminOAuthOpen] = createSignal<Record<string, boolean>>({});
  const [oauthDrafts, setOAuthDrafts] = createSignal<Record<string, OAuthDraftState>>({});
  const [oauthInfo, setOAuthInfo] = createSignal<ServerOAuthInfo | null>(null);
  const [oauthLoading, setOAuthLoading] = createSignal(false);
  // Cached OAuth capability answers for unconnected auth_required servers so a
  // server without dynamic registration or CIMD prioritizes Access Token first
  // without forcing the user into folded OAuth client settings.
  const [probedOAuth, setProbedOAuth] = createSignal<Record<string, ServerOAuthInfo>>({});
  const lastProbedKey = new Map<string, string>();
  const probeSeq = new Map<string, number>();
  const manuallyClosed = new Set<string>();
  let focusTokenInput = false;
  let oauthLoadSeq = 0;
  let disposed = false;
  onCleanup(() => {
    disposed = true;
  });
  const nextProbeSeq = (server: string): number => {
    const next = (probeSeq.get(server) ?? 0) + 1;
    probeSeq.set(server, next);
    return next;
  };
  const canChooseScope = () =>
    !props.soloLocal && props.isAdmin && props.servers.some((server) => server.scope === "space");
  const connectionScope = (server: McpServer): "space" | "user" =>
    server.scope === "space" && canChooseScope() ? props.scope : "user";
  const personal = (server: McpServer) =>
    server.credential === "user" || server.credential === "space-and-user";
  const connectable = (server: McpServer) =>
    server.scope === "space" || server.by === props.accountId;
  const http = (server: McpServer) => server.transport !== "stdio" && server.url !== null;
  const oauthSettings = (server: McpServer) => connectable(server) && http(server);
  const personalOAuthClient = (server: McpServer): OAuthClientView | undefined =>
    server.scope === "space"
      ? server.oauth_client?.source === "user"
        ? server.oauth_client
        : undefined
      : server.oauth_client;
  const spaceOAuthClient = (server: McpServer): OAuthClientView | undefined =>
    server.space_oauth_client ??
    (server.oauth_client?.source === "user" ? undefined : server.oauth_client);
  const showPersonalClear = (server: McpServer) =>
    server.scope === "space"
      ? server.oauth_client?.source === "user"
      : server.oauth_client?.source === "space";
  const tokenPreferred = (server: McpServer) =>
    oauthTokenPreferred(server, probedOAuth()[server.server]);
  const rememberProbedOAuth = (server: string, info: ServerOAuthInfo) => {
    setProbedOAuth((existing) => ({ ...existing, [server]: info }));
    props.onOAuthProbe?.(server, info);
  };
  const builtinGithub = () =>
    props.packageSource === "builtin://official" && props.packageName === "github";
  const tokenGuide = () =>
    props.packageSource === "builtin://official" && props.packageName !== undefined
      ? (BUILTIN_TOKEN_GUIDANCE[props.packageName] ?? null)
      : null;
  // A sign-in can only start when discovery registers the client, a configured
  // client applies to the reader, or the server accepts a Client ID Metadata
  // Document on a public HTTPS origin. Until the settings are read the hint
  // stays away.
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
  const draftKey = (prefix: string, server: McpServer) => `${prefix}:${server.server}`;
  const draftFor = (key: string, client: OAuthClientView | undefined): OAuthDraftState =>
    oauthDrafts()[key] ?? initialOAuthDraft(client);
  const updateDraft = (
    key: string,
    client: OAuthClientView | undefined,
    patch: Partial<OAuthDraftState>,
  ) => {
    setOAuthDrafts((current) => ({
      ...current,
      [key]: { ...(current[key] ?? initialOAuthDraft(client)), ...patch },
    }));
  };
  const resetDraft = (key: string) => {
    setOAuthDrafts((current) => {
      if (!(key in current)) return current;
      const next = { ...current };
      delete next[key];
      return next;
    });
  };

  let lastResetSignature: string | undefined;
  createEffect(
    () =>
      `${props.accountId}|${props.isAdmin}|${props.servers
        .map((server) => `${server.server}:${server.connected}`)
        .join(",")}`,
    (signature) => {
      if (signature === lastResetSignature) return;
      lastResetSignature = signature;
      manuallyClosed.clear();
      setConnecting(null);
      setToken("");
    },
  );

  createEffect(
    () => [props.servers, props.isAdmin, props.accountId] as const,
    ([servers]) => {
      untrack(() => {
        for (const server of servers) {
          if (
            server.connected ||
            server.reason !== "auth_required" ||
            !connectable(server) ||
            !http(server)
          ) {
            continue;
          }
          const key = `${server.oauth_client?.client_id ?? ""}:${server.oauth_client?.source ?? ""}`;
          if (lastProbedKey.get(server.server) === key) continue;
          const forceRefresh = lastProbedKey.has(server.server);
          lastProbedKey.set(server.server, key);
          const seq = nextProbeSeq(server.server);
          void props
            .onOAuthInfo(server.server, forceRefresh, true)
            .then((info) => {
              if (disposed || probeSeq.get(server.server) !== seq) return;
              if (info !== null) {
                rememberProbedOAuth(server.server, info);
              } else {
                lastProbedKey.delete(server.server);
                props.onOAuthProbe?.(server.server, null);
              }
            })
            .catch(() => {
              if (probeSeq.get(server.server) === seq) lastProbedKey.delete(server.server);
            });
        }
      });
    },
  );

  let lastOAuthAccount: string | undefined;
  createEffect(
    () => `${props.accountId}|${props.isAdmin}`,
    (key) => {
      if (key === lastOAuthAccount) return;
      lastOAuthAccount = key;
      setAdminOAuthOpen({});
      setOAuthDrafts({});
    },
  );

  // When browser OAuth requires a preconfigured client, open the access token
  // input immediately so the user lands directly on the token field with zero
  // extra clicks, while respecting an explicit collapse.
  createEffect(
    () => {
      if (connecting() !== null) return null;
      const preferred = props.servers.find(
        (server) =>
          connectable(server) && tokenPreferred(server) && !manuallyClosed.has(server.server),
      );
      return preferred?.server ?? null;
    },
    (preferredServer) => {
      if (preferredServer !== null) setConnecting(preferredServer);
    },
  );

  function toggle(server: string) {
    if (props.busy) return;
    setToken("");
    setConnecting((current) => {
      if (current === server) {
        manuallyClosed.add(server);
        return null;
      }
      manuallyClosed.delete(server);
      focusTokenInput = true;
      return server;
    });
  }

  async function connect(event: SubmitEvent, server: McpServer) {
    event.preventDefault();
    if (props.busy || token() === "") return;
    const credential = token();
    setToken("");
    try {
      await props.onConnect(server.server, credential, connectionScope(server));
    } finally {
      manuallyClosed.delete(server.server);
      setConnecting(null);
    }
  }

  function toggleOAuth(server: McpServer) {
    if (props.busy) return;
    const open = oauthOpen() === server.server;
    setOAuthOpen(open ? null : server.server);
    setOAuthInfo(null);
    if (open) {
      oauthLoadSeq += 1;
      setOAuthLoading(false);
      return;
    }
    void loadOAuthInfo(server.server);
  }

  async function loadOAuthInfo(server: string, refresh = false): Promise<void> {
    setOAuthLoading(true);
    const panelSeq = ++oauthLoadSeq;
    const seq = nextProbeSeq(server);
    try {
      const info = await props.onOAuthInfo(server, refresh, false);
      if (disposed) return;
      if (info !== null && probeSeq.get(server) === seq) {
        rememberProbedOAuth(server, info);
      }
      if (panelSeq === oauthLoadSeq && oauthOpen() === server) setOAuthInfo(info);
    } catch {
      // The model reports the reason and this panel shows its fixed fallback.
      if (!disposed && panelSeq === oauthLoadSeq && oauthOpen() === server) setOAuthInfo(null);
    } finally {
      if (!disposed && panelSeq === oauthLoadSeq && oauthOpen() === server) {
        setOAuthLoading(false);
      }
    }
  }

  return (
    <div class="plugin-connections">
      <Show when={canChooseScope()}>
        <Field
          label={t("plugins.connection.scope")}
          hint={
            props.scope === "space"
              ? t("plugins.connection.scope.spaceHint")
              : t("plugins.connection.scope.userHint")
          }
          class="plugin-connections__scope"
        >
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
        </Field>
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
                    {tokenPreferred(server)
                      ? !props.isAdmin && server.scope === "space"
                        ? t("plugins.connection.tokenPreferredMemberHint")
                        : t("plugins.connection.tokenPreferredHint")
                      : server.reason === "auth_required"
                        ? !props.isAdmin && server.scope === "space"
                          ? t("plugins.connection.memberAuthHint")
                          : t("plugins.connection.authHint")
                        : server.reason === "unreachable" || server.reason === "failed"
                          ? t("plugins.connection.failedHint")
                          : server.transport === "stdio" && server.reason
                            ? server.reason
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
                    <Field label={t("integrations.token")}>
                      <PasswordInput
                        ref={(input) => {
                          if (focusTokenInput) {
                            focusTokenInput = false;
                            queueMicrotask(() => input.focus());
                          }
                        }}
                        name={`connection_token_${server.server}`}
                        autocomplete="off"
                        value={token()}
                        onInput={(event) => setToken(event.currentTarget.value)}
                        showLabel={t("common.showSecret")}
                        hideLabel={t("common.hideSecret")}
                      />
                    </Field>
                    <Button
                      variant={tokenPreferred(server) ? "primary" : "quiet"}
                      type="submit"
                      disabled={props.busy || token() === ""}
                    >
                      {personal(server)
                        ? t("integrations.replaceCredential")
                        : t("integrations.connect")}
                    </Button>
                    <Show when={tokenGuide()}>
                      {(guide) => (
                        <p
                          class="plugin-connections__token-guide"
                          data-token-guide={props.packageName}
                        >
                          <span>{t(guide().hintKey)}</span>{" "}
                          <a
                            class="plugin-connections__token-link"
                            href={guide().url}
                            target="_blank"
                            rel="noopener noreferrer"
                          >
                            {t(guide().linkLabelKey)}
                            <Icon name="external" size="sm" />
                          </a>
                        </p>
                      )}
                    </Show>
                  </form>
                </Show>
              </div>
              <div class="library__actions">
                <Show when={connectable(server) && http(server) && tokenPreferred(server)}>
                  <Button
                    variant={connecting() === server.server ? "soft" : "primary"}
                    size="sm"
                    data-token-preferred=""
                    ariaExpanded={connecting() === server.server}
                    disabled={props.busy}
                    onClick={() => toggle(server.server)}
                  >
                    {personal(server)
                      ? t("integrations.replaceCredential")
                      : t("plugins.connection.useToken")}
                  </Button>
                </Show>
                <Show
                  when={
                    connectable(server) &&
                    http(server) &&
                    !tokenPreferred(server) &&
                    (!server.connected ||
                      (server.scope === "space" && !personal(server) && !props.isAdmin))
                  }
                >
                  <Button
                    variant="quiet"
                    size="sm"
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
                  </Button>
                </Show>
                <Show
                  when={
                    connectable(server) &&
                    !server.connected &&
                    (server.reason === "unreachable" || server.reason === "failed")
                  }
                >
                  <Button
                    variant="quiet"
                    size="sm"
                    disabled={props.busy}
                    onClick={() => run(() => props.onRetry(server.server))}
                  >
                    {t("common.retry")}
                  </Button>
                </Show>
                <Show when={connectable(server) && http(server) && !tokenPreferred(server)}>
                  <Button
                    variant="quiet"
                    size="sm"
                    ariaExpanded={connecting() === server.server}
                    disabled={props.busy}
                    onClick={() => toggle(server.server)}
                  >
                    {personal(server)
                      ? t("integrations.replaceCredential")
                      : t("plugins.connection.useToken")}
                  </Button>
                </Show>
                <Show when={oauthSettings(server)}>
                  <Button
                    variant="quiet"
                    size="sm"
                    ariaExpanded={oauthOpen() === server.server}
                    ariaControls={`oauth-client-settings-${server.server}`}
                    data-oauth-toggle={server.server}
                    disabled={props.busy}
                    onClick={() => toggleOAuth(server)}
                  >
                    {t("plugins.connection.oauth.title")}
                  </Button>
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
                <div class="plugin-connections__oauth-personal" data-oauth-personal={server.server}>
                  <Show when={server.scope === "space"}>
                    <h4 class="field__label">{t("plugins.connection.oauth.personalTitle")}</h4>
                    <p class="field__hint">{t("plugins.connection.oauth.personalHint")}</p>
                  </Show>
                  <Show
                    when={personalOAuthClient(server)}
                    fallback={
                      <Show
                        when={server.scope === "space" && spaceOAuthClient(server)}
                        fallback={
                          <p class="field__hint">{t("plugins.connection.oauth.noClient")}</p>
                        }
                      >
                        {(client) => (
                          <p class="field__hint">
                            {t("plugins.connection.oauth.fallbackHint", {
                              source: sourceLabel(client().source),
                            })}
                          </p>
                        )}
                      </Show>
                    }
                  >
                    {(client) => <OAuthClientFacts client={client()} />}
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
                          <CopyableValue
                            value={info().redirect_uri}
                            copyLabel={t("plugins.connection.oauth.copy")}
                            copiedLabel={t("plugins.connection.oauth.copied")}
                            failedLabel={t("plugins.connection.oauth.copyFailed")}
                          />
                        )}
                      </Show>
                    </Show>
                  </div>
                  <Show when={builtinGithub()}>
                    <div class="plugin-connections__oauth-guide" data-oauth-guide="github">
                      <p class="field__hint">
                        {t("plugins.connection.oauth.githubGuide")}{" "}
                        <a
                          class="plugin-connections__token-link"
                          href={GITHUB_OAUTH_APP_URL}
                          target="_blank"
                          rel="noopener noreferrer"
                        >
                          {t("plugins.connection.oauth.githubGuideLink")}
                          <Icon name="external" size="sm" />
                        </a>
                      </p>
                      <p class="field__hint">
                        {t("plugins.connection.oauth.githubGuideScopes", {
                          scopes: GITHUB_OAUTH_SCOPES,
                          offlineAccess: GITHUB_OAUTH_OFFLINE_SCOPE,
                        })}
                      </p>
                    </div>
                  </Show>
                  <OAuthClientEditor
                    server={server}
                    target="user"
                    busy={props.busy}
                    namePrefix="oauth"
                    draft={() => draftFor(draftKey("oauth", server), personalOAuthClient(server))}
                    onDraft={(patch) =>
                      updateDraft(draftKey("oauth", server), personalOAuthClient(server), patch)
                    }
                    onResetDraft={() => resetDraft(draftKey("oauth", server))}
                    saveLabel={t("plugins.connection.oauth.save")}
                    clearLabel={
                      server.scope === "space"
                        ? t("plugins.connection.oauth.clearPersonal")
                        : t("plugins.connection.oauth.clear")
                    }
                    clearAriaLabel={
                      server.scope === "space"
                        ? t("plugins.connection.oauth.clearPersonalNamed", {
                            name: server.name,
                          })
                        : t("plugins.connection.oauth.clearNamed", { name: server.name })
                    }
                    clearHint={
                      server.scope === "space"
                        ? t("plugins.connection.oauth.clearPersonalHint")
                        : t("plugins.connection.oauth.clearHint")
                    }
                    showClear={showPersonalClear(server)}
                    onOAuthClientSet={props.onOAuthClientSet}
                    onOAuthClientClear={props.onOAuthClientClear}
                    onSaved={() => {
                      if (!disposed) void loadOAuthInfo(server.server, true);
                    }}
                  />
                </div>
                <Show when={props.isAdmin && server.scope === "space"}>
                  <Disclosure
                    title={t("plugins.connection.oauth.adminTitle")}
                    class="plugin-connections__oauth-admin"
                    data-oauth-admin={server.server}
                    open={adminOAuthOpen()[server.server] ?? false}
                    onToggle={(open) =>
                      setAdminOAuthOpen((current) => ({ ...current, [server.server]: open }))
                    }
                  >
                    <p class="field__hint field__hint--warn">
                      {t("plugins.connection.oauth.adminHint")}
                    </p>
                    <Show
                      when={spaceOAuthClient(server)}
                      fallback={<p class="field__hint">{t("plugins.connection.oauth.noClient")}</p>}
                    >
                      {(client) => <OAuthClientFacts client={client()} />}
                    </Show>
                    <Show when={spaceOAuthClient(server)?.source === "deployment"}>
                      <p class="field__hint">{t("plugins.connection.oauth.deploymentNote")}</p>
                    </Show>
                    <OAuthClientEditor
                      server={server}
                      target="space"
                      busy={props.busy}
                      namePrefix="oauth_admin"
                      draft={() =>
                        draftFor(draftKey("oauth_admin", server), spaceOAuthClient(server))
                      }
                      onDraft={(patch) =>
                        updateDraft(
                          draftKey("oauth_admin", server),
                          spaceOAuthClient(server),
                          patch,
                        )
                      }
                      onResetDraft={() => resetDraft(draftKey("oauth_admin", server))}
                      saveLabel={t("plugins.connection.oauth.save")}
                      clearLabel={t("plugins.connection.oauth.clear")}
                      clearAriaLabel={t("plugins.connection.oauth.clearNamed", {
                        name: server.name,
                      })}
                      clearHint={t("plugins.connection.oauth.clearHint")}
                      showClear={spaceOAuthClient(server)?.source === "space"}
                      onOAuthClientSet={props.onOAuthClientSet}
                      onOAuthClientClear={props.onOAuthClientClear}
                      onSaved={() => {
                        if (!disposed) void loadOAuthInfo(server.server, true);
                      }}
                    />
                  </Disclosure>
                </Show>
              </section>
            </Show>
          </>
        )}
      </For>
    </div>
  );
}
