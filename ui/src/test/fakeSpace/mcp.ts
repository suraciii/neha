//! The MCP server slice of the fake Space: its command answers.

import type { CommandResultMap, McpServer } from "@/shared/api";
import type { FakeContext } from "./context";
import {
  bindUrl,
  oauthRedirectUri,
  type SignInFlow,
  signInRefusedReason,
  signInReplacedReason,
} from "./fixtures";

export function mcpCommand(ctx: FakeContext, name: string, args: unknown): unknown {
  const { space, account, refuseCommand, signInStateOf, nextServerId } = ctx;
  switch (name) {
    case "mcp_tools": {
      const asked = args as { server: string };
      const known = space.servers.find((server) => server.server === asked.server);
      if (!known) throw refuseCommand("not_found", "no such MCP server");
      if (!known.connected) {
        return {
          server: known.server,
          connected: false,
          tools: [],
          reason: known.reason ?? "failed",
        } satisfies CommandResultMap["mcp_tools"];
      }
      const tools =
        space.mcpTools[known.server] ??
        (known.server === "s1"
          ? [{ name: "search", description: "Search the web." }]
          : known.server === "s3"
            ? [{ name: "write_report", description: "Write the weekly report." }]
            : []);
      return {
        server: known.server,
        connected: true,
        tools: tools.map((tool) => ({ ...tool })),
      } satisfies CommandResultMap["mcp_tools"];
    }
    case "mcp_app_call": {
      const asked = args as {
        message: string;
        tool: string;
        arguments?: unknown;
        confirmed?: boolean;
      };
      const call = {
        message: asked.message,
        tool: asked.tool,
        arguments: asked.arguments ?? {},
        ...(asked.confirmed ? { confirmed: true } : {}),
      };
      space.mcpAppCalls.push(call);
      if (space.mcpAppCallReply !== null)
        return space.mcpAppCallReply satisfies CommandResultMap["mcp_app_call"];
      return {
        status: "ok",
        result: { content: [{ type: "text", text: `${asked.tool} ran` }] },
      } satisfies CommandResultMap["mcp_app_call"];
    }
    case "mcp_app_resource": {
      const asked = args as { message: string; uri: string };
      space.mcpAppResources.push({ message: asked.message, uri: asked.uri });
      if (space.mcpAppResourceReply !== null)
        return space.mcpAppResourceReply satisfies CommandResultMap["mcp_app_resource"];
      return {
        status: "ok",
        result: {
          contents: [{ uri: asked.uri, mimeType: "text/html", text: "<p>app</p>" }],
        },
      } satisfies CommandResultMap["mcp_app_resource"];
    }
    case "mcp_preview_url": {
      const asked = args as {
        url: string;
        name?: string;
        from_public_directory?: boolean;
        directory_query?: string;
      };
      space.sent.push(asked);
      if (space.browse.allow_custom_mcp_urls === false && !asked.from_public_directory) {
        throw refuseCommand("forbidden", "this Deployment does not allow adding a custom MCP URL");
      }
      const preset = space.personalUrlPreviews[asked.url];
      if (preset !== undefined) {
        return {
          ...preset,
          ...(asked.name ? { name: asked.name } : {}),
        } satisfies CommandResultMap["mcp_preview_url"];
      }
      let derived = "mcp-server";
      try {
        const host = new URL(asked.url).hostname.replace(/[^a-z0-9-]/gi, "-").toLowerCase();
        if (host.length > 0) derived = host.slice(0, 32);
      } catch {
        throw refuseCommand("invalid_argument", "invalid MCP URL");
      }
      return {
        url: asked.url,
        name: asked.name?.trim() || derived,
        title: null,
        description: null,
        version: null,
        homepage: null,
        auth_required: true,
        tools: [],
        tool_count: 0,
        resource_name: null,
        resource_documentation: null,
      } satisfies CommandResultMap["mcp_preview_url"];
    }
    case "mcp_add": {
      const asked = args as {
        name: string;
        url: string;
        scope: "space" | "user";
        credential?: string;
      };
      space.sent.push(asked);
      const existing = space.servers.find(
        (server) =>
          asked.scope === "space" &&
          server.name === asked.name &&
          (asked.url === "" || server.url === asked.url),
      );
      if (existing) {
        space.servers = space.servers.map((server) =>
          server.server === existing.server
            ? { ...server, connected: true, credential: "user", reason: undefined }
            : server,
        );
        return {
          server: existing.server,
          name: existing.name,
          url: existing.url ?? "",
          scope: existing.scope,
          user: account.id,
          by: account.id,
          connected: true,
        } satisfies CommandResultMap["mcp_add"];
      }
      const connected = asked.credential !== undefined;
      const added: McpServer = {
        server: nextServerId(),
        name: asked.name,
        transport: "streamable-http",
        url: asked.url,
        scope: asked.scope,
        user: asked.scope === "user" ? account.id : null,
        by: account.id,
        by_name: account.display_name,
        connected,
        credential: asked.credential === undefined ? "none" : "user",
        ...(connected ? {} : { reason: "auth_required" as const }),
      };
      space.servers = [...space.servers, added];
      return {
        server: added.server,
        name: added.name,
        url: added.url ?? "",
        scope: added.scope,
        user: account.id,
        by: account.id,
        connected,
      } satisfies CommandResultMap["mcp_add"];
    }
    case "mcp_connect": {
      const asked = args as { server: string; credential?: string };
      space.sent.push(asked);
      if (asked.credential === undefined || asked.credential === "") {
        throw refuseCommand("invalid_argument", "a credential is required");
      }
      // Every credential is personal: a Space server keeps only this caller's
      // credential for them.
      space.servers = space.servers.map((server) =>
        server.server === asked.server
          ? {
              ...server,
              connected: true,
              credential: "user",
              reason: undefined,
            }
          : server,
      );
      return {
        server: asked.server,
        connected: true,
        user: account.id,
      } satisfies CommandResultMap["mcp_connect"];
    }
    case "mcp_oauth_info": {
      const asked = args as { server: string };
      const known = space.servers.find((server) => server.server === asked.server);
      if (!known) throw refuseCommand("not_found", "no such MCP server");
      if (known.url === null) {
        throw refuseCommand("invalid_argument", "only an HTTP MCP server uses an OAuth client");
      }
      const override = space.oauthInfo[known.server];
      const oauth_client = override?.oauth_client ?? known.oauth_client;
      const space_oauth_client =
        override?.space_oauth_client ??
        (known.oauth_client?.source === "user" ? known.space_oauth_client : known.oauth_client);
      const registration_supported = override?.registration_supported ?? false;
      const sign_in_ready =
        override?.sign_in_ready ?? (registration_supported || oauth_client !== undefined);
      const reason = override?.reason ?? (sign_in_ready ? undefined : ("client_required" as const));
      return {
        server: known.server,
        url: known.url,
        issuer: override?.issuer ?? "https://auth.example.com",
        redirect_uri: override?.redirect_uri ?? oauthRedirectUri(),
        registration_supported,
        scopes_supported: override?.scopes_supported ?? ["read", "write"],
        ...(oauth_client === undefined ? {} : { oauth_client }),
        ...(space_oauth_client === undefined ? {} : { space_oauth_client }),
        sign_in_ready,
        ...(reason === undefined ? {} : { reason }),
      } satisfies CommandResultMap["mcp_oauth_info"];
    }
    case "mcp_oauth_client_set": {
      const asked = args as {
        server: string;
        scope?: "user" | "space";
        client_id: string;
        client_secret?: string | null;
        scopes?: string | null;
        auth_method?: "none" | "client_secret_basic" | "client_secret_post";
        send_resource?: boolean;
      };
      space.sent.push(asked);
      const known = space.servers.find((server) => server.server === asked.server);
      if (!known) throw refuseCommand("not_found", "no such MCP server");
      if (known.url === null) {
        throw refuseCommand("invalid_argument", "only an HTTP MCP server uses an OAuth client");
      }
      const target = asked.scope ?? (space.account.is_admin ? "space" : "user");
      if (known.scope === "user" && target === "space") {
        throw refuseCommand("invalid_argument", "a personal MCP server has no Space-level client");
      }
      if (known.scope === "space" && target === "space" && !space.account.is_admin) {
        throw refuseCommand("forbidden", "only an Admin configures a Space OAuth client");
      }
      const has_secret =
        asked.client_secret !== null &&
        asked.client_secret !== undefined &&
        asked.client_secret !== "";
      const auth_method = asked.auth_method ?? (has_secret ? "client_secret_basic" : "none");
      const send_resource = asked.send_resource ?? true;
      const client: NonNullable<McpServer["oauth_client"]> = {
        client_id: asked.client_id,
        has_secret,
        auth_method,
        send_resource,
        source: target === "user" && known.scope === "space" ? "user" : "space",
        ...(asked.scopes === null || asked.scopes === undefined || asked.scopes === ""
          ? {}
          : { scopes: asked.scopes }),
      };
      space.servers = space.servers.map((server) =>
        server.server === known.server
          ? target === "user" && server.scope === "space"
            ? { ...server, oauth_client: client }
            : { ...server, oauth_client: client, space_oauth_client: client }
          : server,
      );
      return {
        server: known.server,
        client_id: client.client_id,
        has_secret,
        auth_method: client.auth_method,
        send_resource: client.send_resource,
        ...(client.scopes === undefined ? {} : { scopes: client.scopes }),
        source: client.source,
        client_scope: target,
        cleared: false,
        user: account.id,
      } satisfies CommandResultMap["mcp_oauth_client_set"];
    }
    case "mcp_oauth_client_clear": {
      const asked = args as { server: string; scope?: "user" | "space" };
      space.sent.push(asked);
      const known = space.servers.find((server) => server.server === asked.server);
      if (!known) throw refuseCommand("not_found", "no such MCP server");
      const target = asked.scope ?? (space.account.is_admin ? "space" : "user");
      if (known.scope === "user" && target === "space") {
        throw refuseCommand("invalid_argument", "a personal MCP server has no Space-level client");
      }
      if (known.scope === "space" && target === "space" && !space.account.is_admin) {
        throw refuseCommand("forbidden", "only an Admin clears a Space OAuth client");
      }
      space.servers = space.servers.map((server) =>
        server.server === known.server
          ? target === "user" && server.scope === "space"
            ? server.oauth_client?.source === "user"
              ? { ...server, oauth_client: server.space_oauth_client }
              : server
            : { ...server, oauth_client: undefined, space_oauth_client: undefined }
          : server,
      );
      return {
        server: known.server,
        has_secret: false,
        client_scope: target,
        cleared: true,
        user: account.id,
      } satisfies CommandResultMap["mcp_oauth_client_clear"];
    }
    case "mcp_remove": {
      const asked = args as { server: string };
      space.sent.push(asked);
      const removed = space.servers.find((server) => server.server === asked.server);
      space.servers = space.servers.filter((server) => server.server !== asked.server);
      return {
        server: asked.server,
        name: removed?.name ?? "server",
        user: account.id,
      } satisfies CommandResultMap["mcp_remove"];
    }
    case "mcp_disconnect": {
      const asked = args as { server: string; clear_legacy_space?: boolean };
      space.sent.push(asked);
      const known = space.servers.find((server) => server.server === asked.server);
      if (!known) throw refuseCommand("not_found", "no such MCP server");
      if (asked.clear_legacy_space) {
        if (!space.account.is_admin || known.scope !== "space") {
          throw refuseCommand(
            "forbidden",
            "only the Admin clears a Space server's legacy shared credential",
          );
        }
        space.servers = space.servers.map((server) => {
          if (server.server !== asked.server) return server;
          const next = { ...server };
          delete next.legacy_space_credential;
          return next;
        });
      } else {
        if (known.scope === "user" && known.user !== space.account.id) {
          throw refuseCommand(
            "forbidden",
            "only the User who connected an MCP server disconnects it",
          );
        }
        space.servers = space.servers.map((server) =>
          server.server === asked.server
            ? { ...server, connected: false, credential: "none", reason: "auth_required" }
            : server,
        );
      }
      return {
        server: asked.server,
        user: space.account.id,
      } satisfies CommandResultMap["mcp_disconnect"];
    }
    case "mcp_sign_in_start": {
      const asked = args as {
        server?: string;
        name?: string;
        url?: string;
        scope?: "space" | "user";
      };
      space.sent.push(asked);
      // One browser sign-in is active per account: a newer start fails an
      // older one that still waits, and that older flow's poll then reads
      // the fixed reason. The newer flow stays pending.
      for (const earlier of space.signIns) {
        if (signInStateOf(earlier.id) === "pending") {
          space.signInStates[earlier.id] = "failed";
        }
      }
      space.signInSeq += 1;
      const started: SignInFlow = {
        id: `i${space.signInSeq}`,
        server: asked.server ?? null,
        name: asked.name ?? null,
        url: asked.url ?? null,
        scope: asked.scope ?? "space",
        done: false,
      };
      space.signInState = "pending";
      space.signIns = [...space.signIns, started];
      space.signInStates[started.id] = "pending";
      return {
        sign_in: started.id,
        url: bindUrl(started.id),
      } satisfies CommandResultMap["mcp_sign_in_start"];
    }
    case "mcp_sign_in_status": {
      const asked = args as { sign_in: string };
      space.sent.push(asked);
      const signingIn = space.signIns.find((flow) => flow.id === asked.sign_in);
      if (!signingIn) throw new Error(`the fake Space has no sign-in ${asked.sign_in}`);
      const state = signInStateOf(signingIn.id);
      space.signInStates[signingIn.id] = state;
      if (state === "finished" && !signingIn.done) {
        signingIn.done = true;
        if (signingIn.server !== null) {
          space.servers = space.servers.map((server) =>
            server.server === signingIn.server
              ? {
                  ...server,
                  connected: true,
                  credential: "user",
                  reason: undefined,
                }
              : server,
          );
        } else {
          const createdId = nextServerId();
          signingIn.server = createdId;
          space.servers = [
            ...space.servers,
            {
              server: createdId,
              name: signingIn.name ?? "server",
              transport: "streamable-http",
              url: signingIn.url ?? "https://mcp.example.com",
              scope: signingIn.scope,
              user: signingIn.scope === "user" ? account.id : null,
              by: account.id,
              by_name: account.display_name,
              connected: true,
              credential: "user",
            },
          ];
        }
      }
      // An older flow answers with the reason the Space recorded when a
      // newer start replaced it; the newest one carries the fixed sentence a
      // refusal or an unreachable exchange reads.
      const replaced = space.signIns.at(-1)?.id !== signingIn.id;
      return {
        sign_in: asked.sign_in,
        state,
        server: signingIn.server,
        connected: state === "finished",
        reason: state === "failed" ? (replaced ? signInReplacedReason : signInRefusedReason) : null,
      } satisfies CommandResultMap["mcp_sign_in_status"];
    }
    case "bot_mcp_enable":
    case "bot_mcp_disable": {
      const asked = args as { bot: string; server: string };
      space.sent.push(asked);
      const known = [space.bot, space.otherBot, space.thirdBot].find(
        (candidate) => candidate.id === asked.bot,
      );
      if (known) {
        if (name === "bot_mcp_enable") {
          known.mcps = [...new Set([...(known.mcps ?? []), asked.server])];
        } else {
          known.mcps = (known.mcps ?? []).filter((id) => id !== asked.server);
          known.mcp_bot_credentials = (known.mcp_bot_credentials ?? []).filter(
            (id) => id !== asked.server,
          );
        }
      }
      const serverName = space.servers.find((server) => server.server === asked.server)?.name;
      return {
        bot: asked.bot,
        server: asked.server,
        name: serverName ?? "server",
      } satisfies CommandResultMap["bot_mcp_disable"];
    }
    case "bot_mcp_credential_set":
    case "bot_mcp_credential_clear": {
      const asked = args as { bot: string; server: string; credential?: string };
      space.sent.push(asked);
      const known = ctx.botFor(asked.bot);
      if (known.owner !== space.account.id) {
        throw refuseCommand("not_found", "no such Bot");
      }
      if (ctx.primaryBotId() === known.id) {
        throw refuseCommand(
          "invalid_argument",
          "the Primary Bot uses each acting User's own credential",
        );
      }
      const server = space.servers.find((entry) => entry.server === asked.server);
      if (!server) throw refuseCommand("not_found", "no such MCP server");
      if (server.scope !== "space") {
        throw refuseCommand("invalid_argument", "a Bot identity belongs to a Space MCP server");
      }
      if (server.transport === "stdio") {
        throw refuseCommand("invalid_argument", "Space no longer launches a stdio MCP server");
      }
      if (!(known.mcps ?? []).includes(server.server)) {
        throw refuseCommand("invalid_argument", "the Bot does not have this MCP server enabled");
      }
      const pkg = space.packages.find((entry) => entry.plugin === server.plugin);
      if (pkg !== undefined && (pkg.name === "gmail" || pkg.name === "fastmail")) {
        throw refuseCommand(
          "invalid_argument",
          "a personal mailbox plugin keeps the acting User's own sign-in",
        );
      }
      if (name === "bot_mcp_credential_set") {
        if ((asked.credential ?? "").trim() === "") {
          throw refuseCommand("invalid_argument", "a Bot MCP credential needs a token");
        }
        known.mcp_bot_credentials = [
          ...new Set([...(known.mcp_bot_credentials ?? []), server.server]),
        ];
        return {
          bot: known.id,
          server: server.server,
          name: server.name,
          configured: true,
        } satisfies CommandResultMap["bot_mcp_credential_set"];
      }
      known.mcp_bot_credentials = (known.mcp_bot_credentials ?? []).filter(
        (id) => id !== server.server,
      );
      return {
        bot: known.id,
        server: server.server,
        name: server.name,
        configured: false,
      } satisfies CommandResultMap["bot_mcp_credential_clear"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
