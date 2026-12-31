//! The Computer slice of the fake Space: its state, reset, and command answers.

import type {
  CommandResultMap,
  Computer,
  ComputerMcpServerConfig,
  ComputerSshCreate,
  ComputerSshProbe,
  ComputerSshUpdate,
  LocalExecutionPolicy,
  SshProbeResult,
} from "@/shared/api";
import type { FakeContext } from "./context";
import {
  type AdminComputer,
  type DesktopCapability,
  defaultComputer,
  defaultHostedComputer,
  defaultOtherComputer,
} from "./fixtures";
import type { FakeSpace } from "./state";

export function computersState(
  initialComputers: Computer[] = [
    defaultComputer(),
    defaultOtherComputer(),
    defaultHostedComputer(),
  ],
) {
  return {
    // The Computers the Space knows, like computer_list answers. A Bot may move
    // between the paired Local ones.
    computers: initialComputers,
    // Whether this Space runs managed Desktops. The fake starts without them so
    // the many Settings tests keep their Computers section.
    computersCapability: {
      hosted_computers: false,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
      compute_supported: false,
      compute_rate_micro_usd_per_hour: 0,
      compute_paused: false,
    } as DesktopCapability,
    // The Hosted Computers the Space was asked to create, and the sharing
    // changes it was asked to make.
    computerCreates: [] as { name: string; sharing: Computer["sharing"] }[],
    computerAdds: [] as { code: string; grant_primary?: boolean }[],
    computerRenames: [] as { computer: string; name: string }[],
    spaceQuotasUpdates: [] as {
      hosted_computers_per_user: number;
      hosted_computers_per_space: number;
    }[],
    computerWakes: [] as string[],
    computerStops: [] as string[],
    adminComputers: [] as AdminComputer[],
    adminStops: [] as string[],
    computerDeletes: [] as string[],
    computerUpdates: [] as {
      computer: string;
      sharing?: Computer["sharing"] | null;
      working_dir?: string | null;
      screen_geometry?: Computer["screen_geometry"];
    }[],
    // The execution policies a Local Computer was asked to adopt.
    computerPolicies: [] as { computer: string; policy: LocalExecutionPolicy }[],
    computerAppGrantRevokes: [] as { computer: string; app_id: string }[],
    computerAppForegroundPolicies: [] as {
      computer: string;
      require_foreground_consent: boolean;
    }[],
    // The SSH probes, creates, and updates the client sent, and the answer a
    // test makes every probe give; null answers from the inputs alone.
    sshProbes: [] as ComputerSshProbe[],
    sshCreates: [] as ComputerSshCreate[],
    sshUpdates: [] as ComputerSshUpdate[],
    sshProbeReply: null as SshProbeResult | null,
    // The Computer-local MCP configuration the fake daemon serves, by
    // Computer id, and a refused configuration reason per Computer.
    mcpConfig: {} as Record<string, ComputerMcpServerConfig[]>,
    mcpConfigErrors: {} as Record<string, string>,
    mcpTestResults: {} as Record<string, Record<string, CommandResultMap["computer_mcp_test"]>>,
  };
}

function copyMcpServer(server: ComputerMcpServerConfig): ComputerMcpServerConfig {
  return {
    ...server,
    ...(server.args ? { args: [...server.args] } : {}),
    ...(server.env ? { env: { ...server.env } } : {}),
  };
}

export function resetComputers(space: FakeSpace): void {
  space.computer.kind = "local";
  space.computer.online = true;
  space.computer.name = "Workstation";
  space.computer.sharing = "shared";
  space.computer.space = false;
  space.computer.working_dir = "/w";
  space.computer.id = "p1";
  space.computer.screen = false;
  space.computer.supports_local_viewing = false;
  space.computer.supports_local_control = false;
  space.computer.screen_viewers = undefined;
  space.computer.app_control = false;
  space.computer.app_grants = [];
  space.computer.require_foreground_consent = undefined;
  space.computer.permissions = [];
  space.computer.asleep = false;
  space.computer.starting = false;
  delete space.computer.execution_policy;
  delete space.otherComputer.execution_policy;
  delete space.hostedComputer.execution_policy;
  delete space.computer.restoring;
  space.otherComputer.kind = "local";
  space.otherComputer.online = false;
  space.otherComputer.name = "Laptop";
  space.otherComputer.sharing = "shared";
  space.otherComputer.space = false;
  space.otherComputer.working_dir = "/other";
  space.otherComputer.id = "p9";
  space.otherComputer.screen = false;
  space.otherComputer.supports_local_viewing = false;
  space.otherComputer.supports_local_control = false;
  space.otherComputer.screen_viewers = undefined;
  space.otherComputer.app_control = false;
  space.otherComputer.app_grants = [];
  space.otherComputer.require_foreground_consent = undefined;
  space.otherComputer.permissions = [];
  space.otherComputer.asleep = false;
  space.otherComputer.starting = false;
  delete space.otherComputer.restoring;
  space.computer.supports_grants = true;
  space.computer.supports_full_access = true;
  space.otherComputer.supports_grants = true;
  space.otherComputer.supports_full_access = true;
  space.computer.sandboxed = true;
  space.otherComputer.sandboxed = true;
  space.hostedComputer.sandboxed = true;
  space.hostedComputer.working_dir = "/hosted";
  delete space.computer.paired;
  delete space.otherComputer.paired;
  delete space.hostedComputer.paired;
  space.hostedComputer.kind = "hosted";
  space.hostedComputer.name = "Space Computer";
  space.hostedComputer.sharing = "shared";
  space.hostedComputer.space = true;
  space.hostedComputer.screen = true;
  space.hostedComputer.supports_local_viewing = false;
  space.hostedComputer.supports_local_control = false;
  space.hostedComputer.screen_viewers = undefined;
  space.hostedComputer.app_control = false;
  space.hostedComputer.app_grants = [];
  space.hostedComputer.require_foreground_consent = undefined;
  space.hostedComputer.permissions = [];
  space.hostedComputer.online = true;
  space.hostedComputer.asleep = false;
  space.hostedComputer.starting = false;
  delete space.hostedComputer.restoring;
  space.computers = [space.computer, space.otherComputer, space.hostedComputer];
  space.computerCreates = [];
  space.computerAdds = [];
  space.computerRenames = [];
  space.spaceQuotasUpdates = [];
  space.computerWakes = [];
  space.computerStops = [];
  space.adminComputers = [];
  space.adminStops = [];
  space.computerDeletes = [];
  space.computerUpdates = [];
  space.computerPolicies = [];
  space.computerAppGrantRevokes = [];
  space.computerAppForegroundPolicies = [];
  space.sshProbes = [];
  space.sshCreates = [];
  space.sshUpdates = [];
  space.sshProbeReply = null;
  space.mcpConfig = {};
  space.mcpConfigErrors = {};
  space.mcpTestResults = {};
  delete space.computer.mcp_servers;
  delete space.computer.mcp_error;
  delete space.otherComputer.mcp_servers;
  delete space.otherComputer.mcp_error;
  delete space.hostedComputer.mcp_servers;
  delete space.hostedComputer.mcp_error;
  space.computersCapability = {
    hosted_computers: false,
    limit: 3,
    used: 0,
    space_limit: 10,
    space_used: 0,
    always_on: false,
    compute_supported: false,
    compute_rate_micro_usd_per_hour: 0,
    compute_paused: false,
  };
}

export function computersCommand(ctx: FakeContext, name: string, args: unknown): unknown {
  const { space, account, emit, refuseCommand, botFor, primaryBotId } = ctx;
  switch (name) {
    case "computer_list":
      return space.computers.map((known) => ({
        ...known,
      })) satisfies CommandResultMap["computer_list"];
    case "computer_capabilities": {
      const used = space.computers.filter(
        (known) => known.owner === space.account.id && known.kind === "hosted" && !known.space,
      ).length;
      const space_used = space.computers.filter(
        (known) => known.kind === "hosted" && !known.space,
      ).length;
      return {
        ...space.computersCapability,
        used,
        space_used,
      } satisfies CommandResultMap["computer_capabilities"];
    }
    case "computer_admin_inventory": {
      if (!space.account.is_admin) {
        throw refuseCommand(
          "forbidden",
          "only the Space Owner or an Admin lists managed Computers",
        );
      }
      const computers = space.computersCapability.hosted_computers
        ? space.adminComputers.map((known) => ({
            ...known,
            bots: known.bots.map((bot) => ({ ...bot })),
          }))
        : [];
      return { computers } satisfies CommandResultMap["computer_admin_inventory"];
    }
    case "computer_admin_stop": {
      if (!space.account.is_admin) {
        throw refuseCommand(
          "forbidden",
          "only the Space Owner or an Admin stops managed Computers",
        );
      }
      if (!space.computersCapability.hosted_computers) {
        throw refuseCommand("invalid_argument", "this Space does not run managed Computers");
      }
      if (space.computersCapability.always_on) {
        throw refuseCommand("invalid_argument", "this Space keeps Desktops awake");
      }
      const asked = args as { computer: string };
      const known = space.adminComputers.find((entry) => entry.id === asked.computer);
      if (known === undefined) throw refuseCommand("not_found", "no such Computer");
      known.online = false;
      known.starting = false;
      known.asleep = true;
      space.adminStops.push(asked.computer);
      return {
        computer: { ...(space.computers.find((entry) => entry.id === known.id) ?? space.computer) },
      } satisfies CommandResultMap["computer_admin_stop"];
    }
    case "computer_wake": {
      const asked = args as { computer: string };
      if (!space.computersCapability.hosted_computers) {
        throw refuseCommand("invalid_argument", "this Space does not run managed Desktops");
      }
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known) throw refuseCommand("not_found", "no such Computer");
      space.computerWakes.push(asked.computer);
      known.asleep = false;
      known.starting = true;
      known.online = false;
      const admin = space.adminComputers.find((entry) => entry.id === known.id);
      if (admin) {
        admin.asleep = false;
        admin.starting = true;
        admin.online = false;
      }
      return { computer: { ...known } } satisfies CommandResultMap["computer_wake"];
    }
    case "computer_stop": {
      const asked = args as { computer: string };
      if (!space.computersCapability.hosted_computers) {
        throw refuseCommand("invalid_argument", "this Space does not run managed Desktops");
      }
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known) throw refuseCommand("not_found", "no such Computer");
      space.computerStops.push(asked.computer);
      known.asleep = true;
      known.starting = false;
      known.online = false;
      const admin = space.adminComputers.find((entry) => entry.id === known.id);
      if (admin) {
        admin.asleep = true;
        admin.starting = false;
        admin.online = false;
      }
      return { computer: { ...known } } satisfies CommandResultMap["computer_stop"];
    }
    case "computer_delete": {
      const asked = args as { computer: string };
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known) throw refuseCommand("not_found", "no such Computer");
      space.computerDeletes.push(asked.computer);
      space.computers = space.computers.filter((entry) => entry.id !== asked.computer);
      space.adminComputers = space.adminComputers.filter((entry) => entry.id !== asked.computer);
      return {
        computer: asked.computer,
        owner: known.owner,
      } satisfies CommandResultMap["computer_delete"];
    }
    case "computer_ssh_probe": {
      // The first probe reports the host key and no credential; the second
      // carries the chosen credential and reports the sign-in.
      const asked = args as ComputerSshProbe;
      space.sshProbes.push(asked);
      if (space.sshProbeReply !== null) return { ...space.sshProbeReply };
      const answered: SshProbeResult = {
        reachable: true,
        host_key_fingerprint: "SHA256:ZmFrZS1ob3N0LWtleS1maW5nZXJwcmludA",
        key_type: "ssh-ed25519",
        methods: ["publickey", "password"],
        auth_ok: asked.auth !== null && asked.auth !== undefined,
        sftp_ok: asked.auth !== null && asked.auth !== undefined,
        ...(asked.auth === null || asked.auth === undefined ? {} : { default_cwd: "/srv/app" }),
      };
      return answered satisfies CommandResultMap["computer_ssh_probe"];
    }
    case "computer_ssh_create": {
      const asked = args as ComputerSshCreate;
      space.sshCreates.push(asked);
      const created: Computer = {
        id: `p${space.computers.length + 10}`,
        owner: "u1",
        kind: "ssh",
        online: true,
        working_dir: asked.working_dir ?? "",
        name: asked.name,
        sharing: asked.sharing,
        space: false,
        screen: false,
        app_control: false,
        permissions: [],
        asleep: false,
        starting: false,
        supports_grants: false,
        supports_full_access: false,
        supports_cwd: true,
        path_style: "posix",
        sandboxed: false,
        ssh: {
          host: asked.host,
          port: asked.port,
          username: asked.username,
          host_key_fingerprint: asked.host_key_fingerprint,
          auth_kind: "private_key" in asked.auth ? "private_key" : "password",
          read_only: asked.read_only,
        },
        ssh_status: "ready",
      };
      space.computers = [...space.computers, created];
      emit("neha.computer.created", {
        computer: created.id,
        owner: created.owner,
        kind: created.kind,
        workspace: created.working_dir,
        name: created.name,
        sharing: created.sharing,
        space: created.space,
        ssh: created.ssh,
      });
      return { ...created } satisfies CommandResultMap["computer_ssh_create"];
    }
    case "computer_ssh_update": {
      const asked = args as ComputerSshUpdate;
      space.sshUpdates.push(asked);
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known) throw refuseCommand("not_found", "no such Computer");
      if (asked.name !== null && asked.name !== undefined) known.name = asked.name;
      if (asked.sharing !== null && asked.sharing !== undefined) known.sharing = asked.sharing;
      if (asked.working_dir !== null && asked.working_dir !== undefined) {
        known.working_dir = asked.working_dir;
      }
      if (known.ssh !== null && known.ssh !== undefined) {
        if (asked.read_only !== null && asked.read_only !== undefined) {
          known.ssh.read_only = asked.read_only;
        }
        if (asked.host !== null && asked.host !== undefined) known.ssh.host = asked.host;
        if (asked.port !== null && asked.port !== undefined) known.ssh.port = asked.port;
        if (asked.username !== null && asked.username !== undefined) {
          known.ssh.username = asked.username;
        }
        if (asked.host_key_fingerprint !== null && asked.host_key_fingerprint !== undefined) {
          known.ssh.host_key_fingerprint = asked.host_key_fingerprint;
        }
        if (asked.auth !== null && asked.auth !== undefined) {
          known.ssh.auth_kind = "private_key" in asked.auth ? "private_key" : "password";
        }
        if (
          (asked.host !== null && asked.host !== undefined) ||
          (asked.port !== null && asked.port !== undefined)
        ) {
          known.ssh_status = "ready";
        }
      }
      emit("neha.computer.updated", {
        computer: known.id,
        sharing: known.sharing,
        ...(known.ssh === null || known.ssh === undefined ? {} : { ssh: known.ssh }),
      });
      if (asked.name !== null && asked.name !== undefined) {
        emit("neha.computer.renamed", { computer: known.id, name: known.name });
      }
      return { ...known } satisfies CommandResultMap["computer_ssh_update"];
    }
    case "computer_create": {
      // A Space names the Hosted Computer it now holds and writes it to the
      // record, so the page hears about its own write.
      const asked = args as { name: string; sharing: Computer["sharing"] };
      space.computerCreates.push(asked);
      const created: Computer = {
        // An id the paired Computers do not carry, so a created Computer is
        // never mistaken for one the machine paired.
        id: `p${space.computers.length + 10}`,
        owner: "u1",
        kind: "hosted",
        online: !space.computersCapability.hosted_computers,
        working_dir: `/hosted/${asked.name}`,
        name: asked.name,
        sharing: asked.sharing,
        space: false,
        screen: true,
        app_control: false,
        permissions: [],
        asleep: space.computersCapability.hosted_computers,
        starting: false,
        supports_grants: false,
        supports_full_access: false,
        supports_cwd: false,
        path_style: "posix" as const,
        sandboxed: true,
      };
      space.computers = [...space.computers, created];
      space.adminComputers = [
        ...space.adminComputers,
        {
          id: created.id,
          owner: created.owner,
          owner_name: space.account.display_name,
          name: created.name,
          space: created.space,
          online: created.online,
          screen: created.screen,
          asleep: created.asleep,
          starting: created.starting,
          bots: [],
        },
      ];
      emit("neha.computer.created", {
        computer: created.id,
        owner: created.owner,
        kind: created.kind,
        workspace: created.working_dir,
        name: created.name,
        sharing: created.sharing,
        space: created.space,
      });
      return { ...created } satisfies CommandResultMap["computer_create"];
    }
    case "computer_add": {
      // The computer appears before its daemon answers. Settings leaves access
      // for the owner to grant separately; older callers grant their Primary Bot.
      const asked = args as (typeof space.computerAdds)[number];
      space.computerAdds.push(asked);
      const primary = asked.grant_primary === false ? null : primaryBotId();
      const id = `p${space.computers.length + 20}`;
      const created: Computer = {
        id,
        owner: space.account.id,
        kind: "local",
        online: false,
        working_dir: `/paired/${asked.code}`,
        name: "Paired Computer",
        sharing: "shared",
        space: false,
        screen: false,
        app_control: false,
        permissions: [],
        asleep: false,
        starting: false,
        supports_grants: true,
        supports_full_access: true,
        supports_cwd: true,
        path_style: "posix" as const,
        sandboxed: true,
        paired: true,
        granted_bots: primary !== null && botFor(primary).computer !== id ? [primary] : [],
      };
      space.computers = [...space.computers, created];
      emit("neha.computer.created", {
        computer: created.id,
        owner: created.owner,
        kind: created.kind,
        workspace: created.working_dir,
        name: created.name,
        sharing: created.sharing,
        space: created.space,
      });
      return { ...created } satisfies CommandResultMap["computer_add"];
    }
    case "computer_update": {
      const asked = args as {
        computer: string;
        sharing?: Computer["sharing"] | null;
        working_dir?: string | null;
        screen_geometry?: Computer["screen_geometry"];
      };
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known) throw new Error("the fake Space has no such Computer");
      space.computerUpdates.push(asked);
      const changed: Record<string, unknown> = {};
      if (asked.sharing !== undefined && asked.sharing !== null) {
        known.sharing = asked.sharing;
        changed.sharing = known.sharing;
      }
      if (typeof asked.working_dir === "string") {
        if (known.owner !== space.account.id) {
          throw refuseCommand("not_found", "the fake Space has no such Computer for this account");
        }
        if (known.kind === "hosted") {
          throw refuseCommand(
            "invalid_argument",
            "only a Local or SSH Computer changes its working directory",
          );
        }
        if (known.kind === "local" && !known.online) {
          throw refuseCommand(
            "invalid_argument",
            "This computer is offline. Connect it before changing its working directory.",
          );
        }
        known.working_dir = asked.working_dir;
        changed.workspace = known.working_dir;
      }
      if (asked.screen_geometry !== undefined && asked.screen_geometry !== null) {
        known.screen_geometry = asked.screen_geometry;
        changed.screen_geometry = known.screen_geometry;
      }
      emit("neha.computer.updated", {
        computer: known.id,
        sharing: known.sharing,
        ...changed,
      });
      return { ...known } satisfies CommandResultMap["computer_update"];
    }
    case "computer_execution_policy_set": {
      const asked = args as { computer: string; policy: LocalExecutionPolicy };
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known) throw refuseCommand("not_found", "no such Computer");
      space.computerPolicies.push(asked);
      known.execution_policy = asked.policy;
      emit("neha.computer.execution_policy", {
        computer: known.id,
        policy: asked.policy,
      });
      return { ...known } satisfies CommandResultMap["computer_execution_policy_set"];
    }
    case "computer_app_grant_revoke": {
      const asked = args as { computer: string; app_id: string };
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known || known.owner !== space.account.id) {
        throw refuseCommand("not_found", "no such Computer");
      }
      if (known.kind !== "local") {
        throw refuseCommand("invalid_argument", "only a Local Computer has app grants");
      }
      space.computerAppGrantRevokes.push(asked);
      known.app_grants = (known.app_grants ?? []).filter((grant) => grant.app_id !== asked.app_id);
      emit("neha.computer.app_grant_revoked", {
        computer: known.id,
        app_id: asked.app_id,
      });
      ctx.onComputerChanged(known.id);
      return { ...known } satisfies CommandResultMap["computer_app_grant_revoke"];
    }
    case "computer_app_foreground_policy_set": {
      const asked = args as { computer: string; require_foreground_consent: boolean };
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known || known.owner !== space.account.id) {
        throw refuseCommand("not_found", "no such Computer");
      }
      if (known.kind !== "local") {
        throw refuseCommand("invalid_argument", "only a Local Computer has an app policy");
      }
      space.computerAppForegroundPolicies.push(asked);
      known.require_foreground_consent = asked.require_foreground_consent;
      emit("neha.computer.foreground_policy_set", {
        computer: known.id,
        require_foreground_consent: asked.require_foreground_consent,
      });
      ctx.onComputerChanged(known.id);
      return { ...known } satisfies CommandResultMap["computer_app_foreground_policy_set"];
    }
    case "computer_mcp_config_get": {
      const asked = args as { computer: string };
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known || known.owner !== space.account.id) {
        throw refuseCommand("not_found", "no such Computer");
      }
      const hostedWorkers =
        space.computersCapability.compute_supported === true ||
        space.computersCapability.hosted_computers === true;
      if (known.kind === "ssh" || (known.kind === "hosted" && !hostedWorkers)) {
        throw refuseCommand("invalid_argument", "Computer MCP is not available here");
      }
      if (!known.online) {
        throw refuseCommand(
          "invalid_argument",
          "This computer is offline. Connect it before reading or changing its MCP servers.",
        );
      }
      const failure = space.mcpConfigErrors[known.id];
      if (failure !== undefined) {
        return {
          servers: [],
          error: failure,
        } satisfies CommandResultMap["computer_mcp_config_get"];
      }
      return {
        servers: (space.mcpConfig[known.id] ?? []).map(copyMcpServer),
      } satisfies CommandResultMap["computer_mcp_config_get"];
    }
    case "computer_mcp_config_set": {
      const asked = args as { computer: string; servers: ComputerMcpServerConfig[] };
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known || known.owner !== space.account.id) {
        throw refuseCommand("not_found", "no such Computer");
      }
      const hostedWorkers =
        space.computersCapability.compute_supported === true ||
        space.computersCapability.hosted_computers === true;
      if (known.kind === "ssh" || (known.kind === "hosted" && !hostedWorkers)) {
        throw refuseCommand("invalid_argument", "Computer MCP is not available here");
      }
      if (!known.online) {
        throw refuseCommand(
          "invalid_argument",
          "This computer is offline. Connect it before reading or changing its MCP servers.",
        );
      }
      const failure = space.mcpConfigErrors[known.id];
      if (failure !== undefined) {
        return {
          servers: (space.mcpConfig[known.id] ?? []).map(copyMcpServer),
          error: failure,
        } satisfies CommandResultMap["computer_mcp_config_set"];
      }
      const saved = asked.servers.map(copyMcpServer);
      space.mcpConfig[known.id] = saved;
      const knownStates = new Map((known.mcp_servers ?? []).map((server) => [server.name, server]));
      known.mcp_servers = saved.map(
        (server) => knownStates.get(server.name) ?? { name: server.name, state: "idle" as const },
      );
      delete known.mcp_error;
      ctx.onComputerChanged(known.id);
      return {
        servers: saved.map(copyMcpServer),
      } satisfies CommandResultMap["computer_mcp_config_set"];
    }
    case "computer_mcp_test": {
      const asked = args as { computer: string; server: string };
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known || known.owner !== space.account.id) {
        throw refuseCommand("not_found", "no such Computer");
      }
      const hostedWorkers =
        space.computersCapability.compute_supported === true ||
        space.computersCapability.hosted_computers === true;
      if (known.kind === "ssh" || (known.kind === "hosted" && !hostedWorkers)) {
        throw refuseCommand("invalid_argument", "Computer MCP is not available here");
      }
      if (!known.online) {
        throw refuseCommand(
          "invalid_argument",
          "This computer is offline. Connect it before reading or changing its MCP servers.",
        );
      }
      const serverName = asked.server.trim();
      const scripted = space.mcpTestResults[known.id]?.[serverName];
      const configured = (space.mcpConfig[known.id] ?? []).find(
        (entry) => entry.name === serverName,
      );
      const result: CommandResultMap["computer_mcp_test"] =
        scripted ??
        (configured === undefined
          ? {
              server: serverName,
              connected: false,
              tool_count: 0,
              tools: [],
              error: `no Computer MCP server named "${serverName}" is configured`,
            }
          : {
              server: serverName,
              connected: true,
              tool_count: 1,
              tools: [{ name: `${serverName}_ping`, description: "Check server health." }],
            });
      if (known.mcp_servers !== undefined) {
        known.mcp_servers = known.mcp_servers.map((entry) =>
          entry.name === serverName
            ? result.connected
              ? { name: entry.name, state: "running" as const, tool_count: result.tool_count }
              : { name: entry.name, state: "failed" as const }
            : entry,
        );
        ctx.onComputerChanged(known.id);
      }
      return result;
    }
    case "computer_rename": {
      const asked = args as { computer: string; name: string };
      const known = space.computers.find((entry) => entry.id === asked.computer);
      if (!known) throw refuseCommand("not_found", "no such Computer");
      space.computerRenames.push(asked);
      known.name = asked.name;
      const admin = space.adminComputers.find((entry) => entry.id === known.id);
      if (admin) admin.name = asked.name;
      emit("neha.computer.renamed", { computer: known.id, name: known.name });
      return { ...known } satisfies CommandResultMap["computer_rename"];
    }
    case "computer_reset": {
      const asked = args as { computer: string };
      space.resets.push(asked.computer);
      return {
        computer: asked.computer,
        bots: [],
        kind: "hosted",
        user: account.id,
      } satisfies CommandResultMap["computer_reset"];
    }
    case "computer_revoke": {
      const asked = args as { computer: string };
      space.revoked.push(asked.computer);
      const known = space.computers.find((entry) => entry.id === asked.computer) ?? space.computer;
      // Revocation withdraws the pairing credential, not the record: the
      // Computer keeps its Bots and Workspace but leaves the current list
      // until it pairs again.
      known.paired = false;
      known.online = false;
      return {
        ...known,
      } satisfies CommandResultMap["computer_revoke"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
