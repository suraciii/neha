import { createEffect, createSignal, For, Show } from "solid-js";
import type { McpServer } from "@/shared/api";
import { t } from "@/shared/i18n";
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
}

function run(action: () => Promise<void>) {
  void action().catch(() => undefined);
}

// A package's MCP connections. Every signed-in member may attach their own
// credential; only an Admin in a multi-member Space chooses Space access.
export default function PluginConnection(props: PluginConnectionProps) {
  const [connecting, setConnecting] = createSignal<string | null>(null);
  const [token, setToken] = createSignal("");
  const canChooseScope = () =>
    props.isAdmin && props.members > 1 && props.servers.some((server) => server.scope === "space");
  const connectionScope = (server: McpServer): "space" | "user" =>
    server.scope === "space" && canChooseScope() ? props.scope : "user";
  const personal = (server: McpServer) =>
    server.credential === "user" || server.credential === "space-and-user";
  const connectable = (server: McpServer) =>
    server.scope === "space" || server.by === props.accountId;
  const http = (server: McpServer) => server.transport !== "stdio" && server.url !== null;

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

  return (
    <div class="plugin-connections">
      <Show when={canChooseScope()}>
        <label class="field plugin-connections__scope">
          <span class="field__label">{t("plugins.connection.scope")}</span>
          <select
            class="input"
            name="connection_scope"
            value={props.scope}
            disabled={props.busy}
            onChange={(event) => {
              setToken("");
              setConnecting(null);
              props.onScopeChange(event.currentTarget.value as "space" | "user");
            }}
          >
            <option value="space">{t("plugins.connection.scope.space")}</option>
            <option value="user">{t("plugins.connection.scope.user")}</option>
          </select>
        </label>
      </Show>
      <For each={props.servers}>
        {(server) => (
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
                  class="btn btn--quiet btn--compact"
                  type="button"
                  disabled={props.busy}
                  onClick={() => run(() => props.onSignIn(server.server, connectionScope(server)))}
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
                  class="btn btn--quiet btn--compact"
                  type="button"
                  disabled={props.busy}
                  onClick={() => run(() => props.onRetry(server.server))}
                >
                  {t("common.retry")}
                </button>
              </Show>
              <Show when={connectable(server)}>
                <button
                  class="btn btn--quiet btn--compact"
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
            </div>
          </div>
        )}
      </For>
    </div>
  );
}
