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
import StatePill from "@/shared/ui/StatePill";
import type { OAuthAuthMethod, ServerOAuthInfo } from "../model/library";
import { serverConnection } from "../model/selectors";
import ConnectionMark from "./ConnectionMark";

export interface PluginConnectionProps {
  servers: McpServer[];
  accountId: string;
  isAdmin: boolean;
  /** Package identifier and source when rendered inside a plugin detail page. */
  packageName?: string;
  packageSource?: string;
  busy: boolean;
  onSignIn: (server: string) => Promise<void>;
  onConnect: (server: string, token: string) => Promise<void>;
  onDisconnect: (server: string, clearLegacySpace: boolean) => Promise<void>;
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
  /** The server whose browser sign-in is still being polled, when any. */
  signingInServer?: string | null;
  /** The authorization page a waiting sign-in can reopen. */
  signingInUrl?: string | null;
  /** A sign-in URL the browser blocked from opening in a popup. */
  signInFallback?: string | null;
  /** Stop polling the current browser sign-in for one server. */
  onCancelSignIn?: (server: string) => void;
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
export function oauthTokenPreferred(
  server: McpServer,
  info: ServerOAuthInfo | undefined,
  supportsToken = true,
): boolean {
  if (
    server.connected ||
    server.reason !== "auth_required" ||
    server.transport === "stdio" ||
    server.url === null
  ) {
    return false;
  }
  return (
    supportsToken && info !== undefined && !info.sign_in_ready && info.reason === "client_required"
  );
}

// A package's MCP connections. Every signed-in member attaches and disconnects
// their own credential and configures their own OAuth app; an Admin keeps the
// shared Space OAuth app in a folded admin section and may clear a retired
// Space-shared credential when one is still present.
export default function PluginConnection(props: PluginConnectionProps) {
  const [connecting, setConnecting] = createSignal<string | null>(null);
  const [token, setToken] = createSignal("");
  const [disconnectArmed, setDisconnectArmed] = createSignal<string | null>(null);
  const [legacyArmed, setLegacyArmed] = createSignal<string | null>(null);
  const [oauthOpen, setOAuthOpen] = createSignal<string | null>(null);
  const [adminOAuthOpen, setAdminOAuthOpen] = createSignal<Record<string, boolean>>({});
  const [oauthDrafts, setOAuthDrafts] = createSignal<Record<string, OAuthDraftState>>({});
  const [oauthInfo, setOAuthInfo] = createSignal<ServerOAuthInfo | null>(null);
  const [oauthLoading, setOAuthLoading] = createSignal(false);
  // Cached OAuth capability answers for unconnected auth_required servers so a
  // server without dynamic registration or CIMD prioritizes Access Token first
  // without forcing the user into folded OAuth client settings.
  const [probedOAuth, setProbedOAuth] = createSignal<Record<string, ServerOAuthInfo>>({});
  const [probeStates, setProbeStates] = createSignal<
    Record<string, "pending" | "ready" | "failed">
  >({});
  const lastProbedKey = new Map<string, string>();
  const probeSeq = new Map<string, number>();
  const manuallyClosed = new Set<string>();
  let autoOpened: string | null = null;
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
  const builtinOfficial = () => props.packageSource === "builtin://official";
  const builtinGithub = () => builtinOfficial() && props.packageName === "github";
  const builtinGmail = () => builtinOfficial() && props.packageName === "gmail";
  // A built-in official plugin with its own OAuth guidance (such as Gmail)
  // must not auto-open an empty access-token field when discovery needs a
  // client; GitHub and custom servers without OAuth guidance still do.
  const supportsToken = () => builtinGithub() || !builtinOfficial();
  const needsProbe = (server: McpServer) =>
    !server.connected && server.reason === "auth_required" && connectable(server) && http(server);
  const probing = (server: McpServer) =>
    needsProbe(server) &&
    probedOAuth()[server.server] === undefined &&
    (probeStates()[server.server] ?? "pending") === "pending";
  const clientRequired = (server: McpServer) => {
    if (!needsProbe(server)) return false;
    const info = probedOAuth()[server.server];
    return info !== undefined && !info.sign_in_ready && info.reason === "client_required";
  };
  const tokenPreferred = (server: McpServer) =>
    oauthTokenPreferred(server, probedOAuth()[server.server], supportsToken());
  const failed = (server: McpServer) =>
    !server.connected && (server.reason === "unreachable" || server.reason === "failed");
  const rememberProbedOAuth = (server: string, info: ServerOAuthInfo) => {
    setProbedOAuth((existing) => ({ ...existing, [server]: info }));
  };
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
      autoOpened = null;
      setConnecting(null);
      setToken("");
      setDisconnectArmed(null);
      setLegacyArmed(null);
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
          setProbeStates((existing) =>
            existing[server.server] === "failed"
              ? existing
              : { ...existing, [server.server]: "pending" },
          );
          const seq = nextProbeSeq(server.server);
          void props
            .onOAuthInfo(server.server, forceRefresh, true)
            .then((info) => {
              if (disposed || probeSeq.get(server.server) !== seq) return;
              if (info !== null) {
                rememberProbedOAuth(server.server, info);
                setProbeStates((existing) => ({ ...existing, [server.server]: "ready" }));
              } else {
                lastProbedKey.delete(server.server);
                setProbeStates((existing) => ({ ...existing, [server.server]: "failed" }));
              }
            })
            .catch(() => {
              if (probeSeq.get(server.server) !== seq) return;
              lastProbedKey.delete(server.server);
              setProbeStates((existing) => ({ ...existing, [server.server]: "failed" }));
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

  // When browser OAuth requires a preconfigured client for a plugin that
  // accepts a token, open the access token input immediately so the user lands
  // directly on the token field with zero extra clicks.
  createEffect(
    () => {
      const preferred = props.servers.find(
        (server) =>
          connectable(server) && tokenPreferred(server) && !manuallyClosed.has(server.server),
      );
      return preferred?.server ?? null;
    },
    (preferredServer) => {
      untrack(() => {
        if (preferredServer !== null) {
          autoOpened = preferredServer;
          if (connecting() !== preferredServer) setConnecting(preferredServer);
          return;
        }
        if (autoOpened !== null) {
          const opened = autoOpened;
          autoOpened = null;
          if (connecting() === opened) setConnecting(null);
        }
      });
    },
  );

  function toggle(server: string) {
    if (props.busy) return;
    setToken("");
    setConnecting((current) => {
      if (current === server) {
        manuallyClosed.add(server);
        if (autoOpened === server) autoOpened = null;
        return null;
      }
      manuallyClosed.delete(server);
      autoOpened = null;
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
      await props.onConnect(server.server, credential);
    } finally {
      manuallyClosed.delete(server.server);
      if (!tokenPreferred(server)) setConnecting(null);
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

  function serverHint(server: McpServer): string {
    if (tokenPreferred(server)) return t("plugins.connection.tokenPreferredHint");
    if (clientRequired(server)) {
      if (builtinGmail()) return t("plugins.connection.oauth.gmailRequired");
      return t("plugins.connection.oauth.configureRequired");
    }
    if (server.reason === "auth_required") return t("plugins.connection.authHint");
    if (server.reason === "unreachable" || server.reason === "failed") {
      return t("plugins.connection.failedHint");
    }
    if (server.transport === "stdio" && server.reason) return server.reason;
    return t("plugins.connection.notConnectedHint");
  }

  return (
    <div class="plugin-connections">
      <For each={props.servers}>
        {(server) => {
          const signingIn = () => props.signingInServer === server.server;
          const canConnect = () => connectable(server) && http(server);
          const showName = () => !(props.servers.length === 1 && props.packageName !== undefined);
          return (
            <div class="plugin-connections__server" data-connection-server={server.server}>
              <div class="plugin-connections__head" data-connection-head="">
                <div class="library__name">
                  <Show when={showName()}>
                    <h3>{server.name}</h3>
                  </Show>
                  <ConnectionMark
                    state={() => (server.connected ? "connected" : serverConnection(server))}
                  />
                </div>
                <Show when={!server.connected && !probing(server)}>
                  <p class="library__description">{serverHint(server)}</p>
                </Show>
                <Show when={props.isAdmin && server.legacy_space_credential === true}>
                  <div
                    class="plugin-connections__legacy"
                    data-legacy-space-credential={server.server}
                  >
                    <p class="plugin-connections__legacy-note">
                      {t("plugins.connection.legacySpaceNotice")}
                    </p>
                    <InlineConfirm
                      armed={legacyArmed() === server.server}
                      label={t("plugins.connection.clearLegacySpace")}
                      ariaLabel={t("plugins.connection.clearLegacySpaceNamed", {
                        name: server.name,
                      })}
                      confirmLabel={t("plugins.connection.clearLegacySpace")}
                      hint={t("plugins.connection.clearLegacySpaceHint")}
                      disabled={props.busy}
                      actionSize="sm"
                      onArm={() => setLegacyArmed(server.server)}
                      onCancel={() => setLegacyArmed(null)}
                      onConfirm={async () => {
                        await props.onDisconnect(server.server, true);
                        if (legacyArmed() === server.server) setLegacyArmed(null);
                      }}
                    />
                  </div>
                </Show>
              </div>
              <div class="plugin-connections__actions" data-connection-actions="">
                <Show when={signingIn()}>
                  <div class="plugin-connections__waiting" data-sign-in-waiting={server.server}>
                    <span role="status">
                      <StatePill
                        state="running"
                        label={t("plugins.connection.waiting")}
                        class="badge--wrap"
                      />
                    </span>
                    <Show when={props.signingInUrl}>
                      {(url) => (
                        <Button
                          variant="soft"
                          size="sm"
                          href={url()}
                          target="_blank"
                          rel="noopener noreferrer"
                        >
                          {t("plugins.connection.reopen")}
                        </Button>
                      )}
                    </Show>
                    <Button
                      variant="quiet"
                      size="sm"
                      disabled={props.busy}
                      onClick={() => props.onCancelSignIn?.(server.server)}
                    >
                      {t("common.cancel")}
                    </Button>
                  </div>
                </Show>
                <Show when={signingIn() && props.signInFallback}>
                  {(address) => (
                    <p class="plugin-connections__fallback" role="status" data-sign-in-fallback>
                      <span>{t("integrations.signInBlocked")}</span>{" "}
                      <a href={address()} target="_blank" rel="noopener noreferrer">
                        {address()}
                      </a>
                    </p>
                  )}
                </Show>
                <Show when={!signingIn()}>
                  <Show when={probing(server)}>
                    <p
                      class="plugin-connections__checking muted"
                      role="status"
                      data-oauth-probing={server.server}
                    >
                      {t("plugins.connection.checking")}
                    </p>
                  </Show>
                  <Show when={!probing(server)}>
                    <Show when={failed(server)}>
                      <Show when={connectable(server)}>
                        <Button
                          variant="soft"
                          size="sm"
                          disabled={props.busy}
                          onClick={() => run(() => props.onRetry(server.server))}
                        >
                          {t("common.retry")}
                        </Button>
                      </Show>
                      <Show when={personal(server) && canConnect()}>
                        <Button
                          variant="quiet"
                          size="sm"
                          disabled={props.busy}
                          onClick={() => run(() => props.onSignIn(server.server))}
                        >
                          {t("plugins.connection.signInAgain")}
                        </Button>
                        <Button
                          variant="quiet"
                          size="sm"
                          ariaExpanded={connecting() === server.server}
                          disabled={props.busy}
                          onClick={() => toggle(server.server)}
                        >
                          {t("integrations.replaceCredential")}
                        </Button>
                      </Show>
                    </Show>
                    <Show when={!failed(server)}>
                      <Show when={!server.connected && canConnect() && !clientRequired(server)}>
                        <Button
                          variant="primary"
                          size="sm"
                          data-sign-in={server.server}
                          disabled={props.busy}
                          onClick={() => run(() => props.onSignIn(server.server))}
                        >
                          {personal(server)
                            ? t("plugins.connection.signInAgain")
                            : t("integrations.signIn")}
                        </Button>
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
                      <Show when={server.connected && canConnect()}>
                        <Button
                          variant="quiet"
                          size="sm"
                          disabled={props.busy}
                          onClick={() => run(() => props.onSignIn(server.server))}
                        >
                          {personal(server)
                            ? t("plugins.connection.signInAgain")
                            : t("integrations.signIn")}
                        </Button>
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
                      <Show
                        when={
                          !server.connected &&
                          canConnect() &&
                          clientRequired(server) &&
                          !tokenPreferred(server)
                        }
                      >
                        <Button
                          variant="primary"
                          size="sm"
                          ariaExpanded={oauthOpen() === server.server}
                          ariaControls={`oauth-client-settings-${server.server}`}
                          data-oauth-toggle={server.server}
                          data-oauth-configure=""
                          disabled={props.busy}
                          onClick={() => toggleOAuth(server)}
                        >
                          {t("plugins.connection.configureOAuth")}
                        </Button>
                      </Show>
                      <Show
                        when={
                          !server.connected &&
                          canConnect() &&
                          clientRequired(server) &&
                          tokenPreferred(server)
                        }
                      >
                        <Button
                          variant="soft"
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
                    </Show>
                    <Show when={connectable(server) && personal(server)}>
                      <InlineConfirm
                        armed={disconnectArmed() === server.server}
                        label={t("plugins.connection.disconnect")}
                        ariaLabel={t("plugins.connection.disconnectNamed", {
                          name: server.name,
                        })}
                        confirmLabel={t("plugins.connection.disconnect")}
                        hint={t("plugins.connection.disconnectHint")}
                        disabled={props.busy}
                        actionSize="sm"
                        onArm={() => setDisconnectArmed(server.server)}
                        onCancel={() => setDisconnectArmed(null)}
                        onConfirm={async () => {
                          await props.onDisconnect(server.server, false);
                          if (disconnectArmed() === server.server) setDisconnectArmed(null);
                        }}
                      />
                    </Show>
                  </Show>
                </Show>
              </div>
              <Show
                when={
                  !probing(server) &&
                  (!failed(server) || (personal(server) && canConnect())) &&
                  !signingIn() &&
                  connecting() === server.server
                }
              >
                <form
                  class="plugin-connections__token"
                  data-connection-token=""
                  data-token-preferred={tokenPreferred(server) ? "" : undefined}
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
              <Show
                when={
                  !probing(server) &&
                  (!failed(server) || (personal(server) && canConnect())) &&
                  !signingIn() &&
                  canConnect() &&
                  !clientRequired(server)
                }
              >
                <div class="plugin-connections__secondary" data-connection-secondary="">
                  <Button
                    variant="link"
                    size="sm"
                    ariaExpanded={oauthOpen() === server.server}
                    ariaControls={`oauth-client-settings-${server.server}`}
                    data-oauth-toggle={server.server}
                    disabled={props.busy}
                    onClick={() => toggleOAuth(server)}
                  >
                    {t("plugins.connection.oauth.title")}
                  </Button>
                </div>
              </Show>
              <Show
                when={
                  !probing(server) &&
                  (!failed(server) || (personal(server) && canConnect())) &&
                  !signingIn() &&
                  oauthSettings(server) &&
                  oauthOpen() === server.server
                }
              >
                <section
                  class="plugin-connections__oauth"
                  id={`oauth-client-settings-${server.server}`}
                  data-oauth-settings={server.server}
                  aria-label={t("plugins.connection.oauth.titleNamed", { name: server.name })}
                >
                  <Show when={needsClient(server.server)}>
                    <p class="field__hint field__hint--warn" role="status">
                      {tokenPreferred(server)
                        ? t("plugins.connection.oauth.clientRequiredToken")
                        : t("plugins.connection.oauth.clientRequired")}
                    </p>
                  </Show>
                  <div
                    class="plugin-connections__oauth-personal"
                    data-oauth-personal={server.server}
                  >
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
                        fallback={
                          <p class="field__hint">{t("plugins.connection.oauth.noClient")}</p>
                        }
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
              <Show
                when={
                  !probing(server) &&
                  !failed(server) &&
                  !signingIn() &&
                  !server.connected &&
                  canConnect() &&
                  clientRequired(server) &&
                  !tokenPreferred(server)
                }
              >
                <div class="plugin-connections__secondary" data-connection-secondary="">
                  <Button
                    variant="link"
                    size="sm"
                    ariaExpanded={connecting() === server.server}
                    data-token-manual={server.server}
                    disabled={props.busy}
                    onClick={() => toggle(server.server)}
                  >
                    {t("plugins.connection.useToken")}
                  </Button>
                </div>
              </Show>
            </div>
          );
        }}
      </For>
    </div>
  );
}
