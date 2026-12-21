//! The Plugin and Skill slice of the fake Space: state, reset, and commands.

import type {
  CommandResultMap,
  DirectoryEntryView,
  InstalledPackage,
  McpAppCallResult,
  McpAppResourceResult,
  McpServer,
  McpTool,
  PackageBrowseView,
  PackageSetup,
  PackageView,
  Skill,
  SkillDetail,
  SkillUpdateInput,
  UrlInstallRequest,
  UrlPreviewView,
} from "@/shared/api";
import type { FakeContext } from "./context";
import {
  defaultBrowse,
  indexEntry,
  indexPreview,
  installedPackage,
  reportServer,
  type SignInFlow,
  searchServer,
  spaceSkill,
  stdioServer,
} from "./fixtures";
import { sameHeaders } from "./helpers";
import type { FakeSpace } from "./state";

export function pluginsState() {
  return {
    // The MCP servers the Space lists, the packages the Admin installed, and the
    // Space's skills. The commands that change them answer from these.
    servers: [searchServer, reportServer, stdioServer] as McpServer[],
    // The OAuth facts `mcp_oauth_info` answers with, keyed by server and merged
    // over the defaults. A test names the redirect URI or the effective client
    // when the defaults are not what it exercises.
    oauthInfo: {} as Record<string, Partial<CommandResultMap["mcp_oauth_info"]>>,
    packages: [installedPackage] as InstalledPackage[],
    skills: [spaceSkill] as Skill[],
    // The slower capability reads. A test names exact answers when the default
    // connected tools or generated script contents are not what it exercises.
    mcpTools: {} as Record<string, McpTool[]>,
    // What `mcp_app_call` and `mcp_app_resource` answer, and the calls the client
    // relayed. An app never sends a credential: the Space reads it from the
    // reader's own Vault, so these arguments are all the client said.
    mcpAppCallReply: null as McpAppCallResult | null,
    mcpAppResourceReply: null as McpAppResourceResult | null,
    mcpAppCalls: [] as {
      message: string;
      tool: string;
      arguments: unknown;
      confirmed?: boolean;
    }[],
    mcpAppResources: [] as { message: string; uri: string }[],
    // The app context each send carried, as the client submitted it.
    appContextsSent: [] as Array<{
      chat: string;
      entries: Array<{ message: string; text: string }>;
    }>,
    skillDetails: {} as Record<string, SkillDetail>,
    // The packages the Space's indexes offer, like plugin_browse answers. A test
    // replaces the view to choose the categories, indexes, and entries a page
    // reads.
    browse: defaultBrowse() as PackageBrowseView,
    // The page `plugin_preview_index` answers with for one entry, by
    // `${index} ${name}`. An entry a test does not name answers with its own
    // preview of the index's package.
    indexPreviews: {} as Record<string, PackageView>,
    // The lines `plugin_detail` reports as skipped, by package name. A test sets
    // them when an install leaves content out, such as a same-name Space Skill.
    packageSkips: {} as Record<string, string[]>,
    // The setup a package declares, by package name, as `plugin_detail` reports
    // it. A test sets this when the package's page should show its setup slot.
    packageSetups: {} as Record<string, PackageSetup>,
    // The connection result an installed preview server starts with, by
    // `${index} ${package} ${server}`. Context7 is public by default; another
    // server starts at sign-in required unless a test says otherwise.
    indexServerStates: {} as Record<
      string,
      { connected: boolean; reason?: "auth_required" | "unreachable" | "failed" }
    >,
    // The package a repository or URL preview reads, by source.
    sourcePreviews: {} as Record<string, PackageView>,
    // The page `plugin_preview_url` answers with, by MCP URL. A URL a test did
    // not register has no preview.
    urlPreviews: {} as Record<string, UrlPreviewView>,
    // The entries `public_directory_search` answers with, and the queries it saw.
    directoryResults: [] as DirectoryEntryView[],
    directoryQueries: [] as string[],
    // The package names whose index install the fake records but answers with a
    // reason the test chose: a timeout-shaped refusal whose install the Space
    // still finished.
    lostIndexInstalls: new Map<string, unknown>(),
    // The source the fake records for an index install, when a test wants it to
    // look like another index installed the same bytes; null records the source
    // the preview page stated.
    indexInstallSource: null as string | null,
    packageOrigins: { g1: "https://index.example.com" } as Record<string, string>,
    removeCleanup: null as string | null,
    // What the newest started sign-in's next poll answers with. A finished
    // sign-in connects the server the start named, or registers the new one; a
    // newer start fails an older pending one with `signInReplacedReason`.
    signInState: "pending" as "pending" | "finished" | "failed",
    // How many browser sign-ins the Space started, and each one in order.
    signInSeq: 0,
    signIns: [] as SignInFlow[],
    signInStates: {} as Record<string, "pending" | "finished" | "failed">,
  };
}

export function resetPlugins(space: FakeSpace): void {
  space.servers = [searchServer, reportServer, stdioServer];
  space.oauthInfo = {};
  space.packages = [installedPackage];
  space.skills = [spaceSkill];
  space.mcpTools = {};
  space.mcpAppCallReply = null;
  space.mcpAppResourceReply = null;
  space.mcpAppCalls = [];
  space.mcpAppResources = [];
  space.appContextsSent = [];
  space.skillDetails = {};
  space.browse = defaultBrowse();
  space.indexPreviews = {};
  space.packageSkips = {};
  space.packageSetups = {};
  space.indexServerStates = {};
  space.sourcePreviews = {};
  space.lostIndexInstalls = new Map();
  space.indexInstallSource = null;
  space.packageOrigins = { g1: "https://index.example.com" };
  space.removeCleanup = null;
  space.signInState = "pending";
  space.signInSeq = 0;
  space.signIns = [];
  space.signInStates = {};
}

export function pluginsCommand(ctx: FakeContext, name: string, args: unknown): unknown {
  const {
    space,
    account,
    emit,
    refuseCommand,
    botFor,
    packageView,
    browseEntry,
    previewFor,
    installPreview,
  } = ctx;
  switch (name) {
    case "skill_detail": {
      const asked = args as { skill: string; script?: string | null };
      const known = space.skills.find((skill) => skill.id === asked.skill);
      if (!known) throw refuseCommand("not_found", "no such Skill");
      const held = space.skillDetails[known.id];
      const detail: SkillDetail = held
        ? {
            ...held,
            scripts: held.scripts.map((script) => ({ ...script })),
            references: held.references.map((file) => ({ ...file })),
            assets: held.assets.map((file) => ({ ...file })),
          }
        : {
            skill: known.id,
            library: known.library,
            bot: known.bot,
            name: known.name,
            description: known.description,
            body: known.body,
            scripts: known.scripts.map((script) => ({
              ...script,
              content: `print(${JSON.stringify(known.name)})`,
            })),
            references: (known.references ?? []).map((file) => ({ ...file })),
            assets: (known.assets ?? []).map((file) => ({ ...file })),
            by: known.library === "space" ? account.id : botFor(known.bot ?? "").owner,
            plugin: known.plugin ?? null,
            truncated: false,
          };
      if (asked.script !== undefined && asked.script !== null) {
        const script = detail.scripts.find((candidate) => candidate.name === asked.script);
        if (!script) throw refuseCommand("not_found", "no such script");
        return {
          ...detail,
          scripts: [
            {
              ...script,
              content: script.content ?? `print(${JSON.stringify(known.name)})`,
            },
          ],
          truncated: false,
        } satisfies CommandResultMap["skill_detail"];
      }
      if (!held && detail.scripts.length > 10) {
        detail.truncated = true;
        detail.scripts = detail.scripts.map((script, index) =>
          index < 10 ? script : { name: script.name, sha256: script.sha256 },
        );
      }
      return detail satisfies CommandResultMap["skill_detail"];
    }
    case "skill_update": {
      const asked = args as SkillUpdateInput;
      space.sent.push(asked);
      const known = space.skills.find((skill) => skill.id === asked.skill);
      if (!known) throw refuseCommand("not_found", "no such Skill");
      if (known.plugin !== null && known.plugin !== undefined) {
        throw refuseCommand("forbidden", "a package Skill cannot be edited");
      }
      if (known.library === "space" && !account.is_admin) {
        throw refuseCommand("forbidden", "only an Admin changes a Space Skill");
      }
      if (known.library === "bot" && botFor(known.bot ?? "").owner !== account.id) {
        throw refuseCommand("forbidden", "only the Bot owner changes its Skill");
      }
      const updated: Skill = {
        ...known,
        description: asked.description,
        body: asked.body,
        scripts:
          asked.scripts == null
            ? known.scripts
            : asked.scripts.map((script, index) => ({
                name: script.name,
                sha256: `sha256:updated-${index + 1}`,
              })),
      };
      space.skills = space.skills.map((skill) => (skill.id === updated.id ? updated : skill));
      const held = space.skillDetails[updated.id];
      if (held) {
        space.skillDetails[updated.id] = {
          ...held,
          description: updated.description,
          body: updated.body,
          scripts: updated.scripts.map((script, index) => {
            const content = asked.scripts?.[index]?.content ?? held.scripts[index]?.content;
            return content === undefined
              ? { name: script.name, sha256: script.sha256 }
              : { name: script.name, sha256: script.sha256, content };
          }),
          truncated: updated.scripts.some(
            (_, index) =>
              (asked.scripts?.[index]?.content ?? held.scripts[index]?.content) === undefined,
          ),
        };
      }
      emit("neha.skill.updated", { skill: updated.id, by: account.id });
      return {
        skill: updated.id,
        name: updated.name,
        description: updated.description,
        scripts: updated.scripts.map((script) => script.name),
        user: account.id,
      } satisfies CommandResultMap["skill_update"];
    }
    case "skill_add": {
      const asked = args as {
        library: "space" | "bot";
        bot?: string;
        document: string;
        scripts?: { name: string; content: string }[];
      };
      space.sent.push(asked);
      const added: Skill = {
        id: `k${space.skills.length + 1}`,
        name: "Added skill",
        description: "Added by a test.",
        body: asked.document,
        scripts: (asked.scripts ?? []).map((script) => ({
          name: script.name,
          sha256: "sha256:0",
        })),
        library: asked.library,
        bot: asked.bot ?? null,
      };
      space.skills = [...space.skills, added];
      return {
        skill: added.id,
        library: added.library,
        bot: added.bot,
        name: added.name,
        description: added.description,
        scripts: added.scripts.map((script) => script.name),
      } satisfies CommandResultMap["skill_add"];
    }
    case "skill_remove": {
      const asked = args as { skill: string };
      space.sent.push(asked);
      const removed = space.skills.find((skill) => skill.id === asked.skill);
      space.skills = space.skills.filter((skill) => skill.id !== asked.skill);
      return {
        skill: asked.skill,
        name: removed?.name ?? "skill",
      } satisfies CommandResultMap["skill_remove"];
    }
    case "bot_skill_enable":
    case "bot_skill_disable": {
      const asked = args as { bot: string; skill: string };
      space.sent.push(asked);
      const known = [space.bot, space.otherBot, space.thirdBot].find(
        (candidate) => candidate.id === asked.bot,
      );
      if (known) {
        known.skills =
          name === "bot_skill_enable"
            ? [...new Set([...(known.skills ?? []), asked.skill])]
            : (known.skills ?? []).filter((id) => id !== asked.skill);
      }
      const skillName = space.skills.find((skill) => skill.id === asked.skill)?.name;
      return {
        bot: asked.bot,
        skill: asked.skill,
        name: skillName ?? "skill",
        enabled: name === "bot_skill_enable",
      } satisfies CommandResultMap["bot_skill_disable"];
    }
    case "plugin_install_index": {
      const asked = args as {
        index: string;
        name: string;
        expected_digest: string;
        expected_source: string;
        expected_installed_digest?: string;
      };
      space.sent.push(asked);
      const entry = browseEntry(asked.index, asked.name);
      if (!entry) throw refuseCommand("not_found", "no such package in the index");
      // The Space refuses an entry whose bytes or source changed since the
      // preview; the page the client confirmed names both.
      const preview = previewFor(entry, asked.index);
      if (preview.digest !== asked.expected_digest) {
        throw refuseCommand(
          "invalid_argument",
          "the package changed since it was previewed; review it again before installing",
        );
      }
      if (preview.source !== asked.expected_source) {
        throw refuseCommand(
          "invalid_argument",
          "the package's source changed since it was previewed; review it again before installing",
        );
      }
      if (asked.expected_installed_digest !== undefined) {
        const current = space.packages.find((pkg) => pkg.name === asked.name);
        if (
          current?.digest !== asked.expected_installed_digest ||
          space.packageOrigins[current.plugin] !== asked.index
        ) {
          throw refuseCommand(
            "invalid_argument",
            "the installed package changed since this update was prepared",
          );
        }
      }
      const installed = installPreview(
        entry,
        preview,
        space.indexInstallSource ?? preview.source,
        asked.index,
      );
      // The entry is one the Space holds now, so the next browse answer marks
      // it as installed.
      space.browse = {
        ...space.browse,
        packages: space.browse.packages.map((known) =>
          known.index === entry.index && known.name === entry.name
            ? {
                ...known,
                installed: true,
                installed_version: installed.version,
                update_available: false,
              }
            : known,
        ),
      };
      // The Space recorded the install; the answer the client reads is lost.
      const lost = space.lostIndexInstalls.get(entry.name);
      if (lost !== undefined) {
        space.lostIndexInstalls.delete(entry.name);
        throw lost;
      }
      // The command returns an install summary, not the package detail. The
      // client must read plugin_detail with this new id.
      return {
        plugin: installed.plugin,
        name: installed.name,
        version: installed.version,
        digest: installed.digest,
        commit: installed.commit,
        source: installed.source,
        servers: installed.servers.map((server) => ({
          server: server.server,
          name: server.name,
          url: server.url ?? undefined,
          command: server.command ?? undefined,
          transport: server.transport ?? undefined,
        })),
        skills: installed.skills,
        skipped: [],
        user: account.id,
      } satisfies CommandResultMap["plugin_install_index"];
    }
    case "plugin_install_pinned": {
      const asked = args as { source: string; digest: string };
      space.sent.push(asked);
      const preview =
        space.sourcePreviews[asked.source] ??
        indexPreview(indexEntry({ name: "custom", version: null }), {
          source: asked.source,
          digest: `sha256:${"4".repeat(64)}`,
        });
      if (preview.digest !== asked.digest) {
        throw refuseCommand(
          "invalid_argument",
          "the package changed since it was previewed; review it again before installing",
        );
      }
      const installed = installPreview(
        indexEntry({ name: preview.name, version: preview.version }),
        preview,
        asked.source,
        asked.source,
      );
      return {
        plugin: installed.plugin,
        name: installed.name,
        version: installed.version,
        digest: installed.digest,
        commit: installed.commit,
        source: installed.source,
        servers: installed.servers.map((server) => ({
          server: server.server,
          name: server.name,
          url: server.url ?? undefined,
          command: server.command ?? undefined,
          transport: server.transport ?? undefined,
        })),
        skills: installed.skills,
        skipped: [],
        user: account.id,
      } satisfies CommandResultMap["plugin_install_pinned"];
    }
    case "plugin_install_url": {
      const asked = args as UrlInstallRequest;
      space.sent.push(asked);
      if (space.browse.allow_custom_mcp_urls === false) {
        if (!asked.plugin.from_public_directory) {
          throw refuseCommand(
            "forbidden",
            "this Deployment does not allow adding a custom MCP URL",
          );
        }
        const offered = space.directoryResults.some(
          (entry) =>
            entry.mcp_url === asked.plugin.url &&
            sameHeaders(entry.headers ?? {}, asked.plugin.headers ?? {}),
        );
        if (!offered) {
          throw refuseCommand(
            "forbidden",
            "the URL is not one the public MCP directory returned; review it in Discover before adding it",
          );
        }
      }
      const preview = space.urlPreviews[asked.plugin.url];
      if (!preview) throw refuseCommand("not_found", "the URL preview was not prepared");
      // The Space refuses bytes that changed since the preview; the page the
      // caller confirmed names the digest it showed.
      if (preview.package.digest !== asked.expected_digest) {
        throw refuseCommand(
          "invalid_argument",
          "the package changed since it was previewed; review it again before installing",
        );
      }
      const installed = installPreview(
        indexEntry({
          index: -1,
          name: preview.package.name,
          version: preview.package.version ?? null,
          description: preview.package.description,
        }),
        preview.package,
        asked.plugin.url,
        `url:${asked.plugin.url}`,
      );
      return {
        plugin: installed.plugin,
        name: installed.name,
        version: installed.version,
        digest: installed.digest,
        commit: installed.commit,
        source: installed.source,
        servers: installed.servers.map((server) => ({
          server: server.server,
          name: server.name,
          url: server.url ?? undefined,
          command: server.command ?? undefined,
          transport: server.transport ?? undefined,
        })),
        skills: installed.skills,
        skipped: [],
        user: account.id,
      } satisfies CommandResultMap["plugin_install_url"];
    }
    case "public_directory_search": {
      const asked = args as { query: string };
      space.sent.push(asked);
      const query = asked.query.trim();
      space.directoryQueries.push(query);
      if (
        space.browse.public_directory_kind === undefined ||
        space.browse.public_directory_kind === null
      ) {
        throw refuseCommand("forbidden", "this Deployment does not enable a public MCP directory");
      }
      return {
        query,
        entries: space.directoryResults.map((entry) => ({
          ...entry,
          ...(entry.headers === undefined ? {} : { headers: { ...entry.headers } }),
        })),
        truncated: false,
      } satisfies CommandResultMap["public_directory_search"];
    }
    case "plugin_install": {
      const asked = args as { source: string };
      space.sent.push(asked);
      const added: InstalledPackage = {
        plugin: `g${space.packages.length + 1}`,
        name: "installed",
        version: null,
        commit: null,
        digest: "sha256:0",
        source: asked.source,
        enabled: true,
        servers: [],
        skills: [],
      };
      space.packages = [...space.packages, added];
      return {
        plugin: added.plugin,
        name: added.name,
        version: added.version,
        digest: added.digest,
        commit: added.commit,
        source: added.source,
        servers: [],
        skills: [],
        skipped: [],
        user: account.id,
      } satisfies CommandResultMap["plugin_install"];
    }
    case "plugin_enable":
    case "plugin_disable": {
      const asked = args as { plugin: string };
      space.sent.push(asked);
      const enabled = name === "plugin_enable";
      space.packages = space.packages.map((plugin) =>
        plugin.plugin === asked.plugin ? { ...plugin, enabled } : plugin,
      );
      return {
        plugin: asked.plugin,
        enabled,
        user: account.id,
      } satisfies CommandResultMap["plugin_disable"];
    }
    case "plugin_remove": {
      const asked = args as { plugin: string };
      space.sent.push(asked);
      const removed = space.packages.find((plugin) => plugin.plugin === asked.plugin);
      space.packages = space.packages.filter((plugin) => plugin.plugin !== asked.plugin);
      space.servers = space.servers.filter((server) => server.plugin !== asked.plugin);
      space.skills = space.skills.filter((skill) => skill.plugin !== asked.plugin);
      for (const known of [space.bot, space.otherBot, space.thirdBot, space.sharedBot]) {
        known.mcps = (known.mcps ?? []).filter(
          (server) => !removed?.servers.some((entry) => entry.server === server),
        );
        known.skills = (known.skills ?? []).filter(
          (skill) => !removed?.skills.some((entry) => entry.skill === skill),
        );
      }
      emit("neha.plugin.removed", { plugin: asked.plugin });
      return {
        plugin: asked.plugin,
        name: removed?.name ?? "package",
        user: account.id,
        ...(space.removeCleanup === null ? {} : { cleanup: space.removeCleanup }),
      } satisfies CommandResultMap["plugin_remove"];
    }
  }
  throw new Error(`the fake Space cannot answer ${name}`);
}
