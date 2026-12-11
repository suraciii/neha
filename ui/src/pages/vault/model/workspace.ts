// The Vault workspace's state: the narrowing the User chose, the one write in
// flight, and the read-only MCP servers that hold a credential. The entries
// themselves are the shell's shared Vault listing, refreshed by the record's
// events; this model narrows them and writes through the same commands.

import type { Accessor } from "solid-js";
import { createEffect, createMemo, createSignal } from "solid-js";
import type {
  Bot,
  CommandArgs,
  Commands,
  McpServer,
  VaultEntry,
  VaultSet,
  VaultTemplate,
  VaultUpdate,
} from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { vaultValueText } from "./display";

/** What the shell's shared Vault read is doing. */
export type VaultReadStatus = "idle" | "loading" | "ready" | "error";

/** The template a row may be narrowed to, or every template. */
export type VaultTemplateFilter = "all" | VaultTemplate;
/** The Bot a row may be narrowed to, or every Bot. */
export type VaultBotFilter = "all" | string;

export interface VaultWorkspaceDeps {
  commands: Commands;
  bots: Accessor<Bot[]>;
  // The shell's shared listing; the record's events refresh it.
  entries: Accessor<VaultEntry[]>;
  status: Accessor<VaultReadStatus>;
  // Whether the workspace is the surface on screen, so a reload into the view
  // and every roster press read the Vault again.
  open: Accessor<boolean>;
  openings: Accessor<number>;
  // Page and library record events. The Vault's own events refresh the shared
  // listing already; a page change asks for a quiet read as well.
  events: Accessor<number>;
  mcpEvents: Accessor<number>;
  // Reads the Vault and publishes its status.
  refresh: () => Promise<"ready" | "error" | "superseded">;
}

// The template a row acts as. A record written before templates holds a single
// secret value, which the secret template now names.
export function effectiveTemplate(entry: VaultEntry): VaultTemplate | null {
  if (entry.template != null) return entry.template;
  return entry.kind === "secret" ? "secret" : null;
}

export function createVaultWorkspace(deps: VaultWorkspaceDeps) {
  const [query, setQuery] = createSignal("");
  const [templateFilter, setTemplateFilter] = createSignal<VaultTemplateFilter>("all");
  const [botFilter, setBotFilter] = createSignal<VaultBotFilter>("all");
  const [repairOnly, setRepairOnly] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  // The message a refused write showed; a dialog keeps it until it closes.
  const [error, setError] = createSignal<string | null>(null);
  // The confirmation line after a successful write.
  const [note, setNote] = createSignal<MessageKey | null>(null);
  // The MCP servers that hold a credential. They are read-only here: Plugins
  // owns their configuration, so the section only reports their state.
  const [mcpServers, setMcpServers] = createSignal<McpServer[]>([]);
  const [mcpStatus, setMcpStatus] = createSignal<VaultReadStatus>("idle");
  const [mcpError, setMcpError] = createSignal<string | null>(null);
  let mcpRequest = 0;

  const entries = () => deps.entries() ?? [];

  async function readMcp(): Promise<void> {
    const request = ++mcpRequest;
    setMcpStatus("loading");
    try {
      const listed = await deps.commands.command("mcp_list");
      if (request !== mcpRequest) return;
      setMcpServers(listed);
      setMcpError(null);
      setMcpStatus("ready");
    } catch (reason) {
      if (request !== mcpRequest) return;
      // The last answer stays on screen; the retry is the section's own.
      setMcpError(messageFor(reason));
      setMcpStatus("error");
    }
  }

  const visible = createMemo(() => {
    const needle = query().trim().toLowerCase();
    const template = templateFilter();
    const bot = botFilter();
    const repair = repairOnly();
    return entries().filter((entry) => {
      if (repair && entry.readable !== false) return false;
      if (bot !== "all") {
        if (entry.bots !== "all" && !(entry.bots.chosen ?? []).includes(bot)) return false;
      }
      if (template !== "all" && effectiveTemplate(entry) !== template) return false;
      if (needle !== "") {
        // A readable value is part of what the User knows the entry by; a
        // secret never reaches this list, so searching the public values can
        // never match one.
        const readable = Object.values(entry.values ?? {}).map(vaultValueText);
        const text = [entry.name, entry.label, entry.hint, ...readable].join("\n").toLowerCase();
        if (!text.includes(needle)) return false;
      }
      return true;
    });
  });

  const filtering = createMemo(
    () =>
      query().trim() !== "" || templateFilter() !== "all" || botFilter() !== "all" || repairOnly(),
  );

  // Refresh whenever the view opens or the roster selects it again. The first
  // render that already shows the Vault (a reload restored to the view) reads
  // too, because its `open` is true from the start.
  createEffect(
    () => ({ open: deps.open(), opening: deps.openings() }),
    (state) => {
      if (!state.open) return;
      void deps.refresh();
      void readMcp();
    },
  );

  // A record event that changed what a page shows asks for a quiet read. The
  // Vault's own events already refreshed the shared listing; this keeps a
  // last-use or another client's change visible while the page is open.
  createEffect(
    () => ({ open: deps.open(), events: deps.events() }),
    (state, previous) => {
      if (!state.open || previous === undefined || previous.events === state.events) return;
      void deps.refresh();
    },
  );

  createEffect(
    () => ({ open: deps.open(), events: deps.mcpEvents() }),
    (state, previous) => {
      if (!state.open || previous === undefined || previous.events === state.events) return;
      void readMcp();
    },
  );

  function clearFilters(): void {
    setQuery("");
    setTemplateFilter("all");
    setBotFilter("all");
    setRepairOnly(false);
  }

  // One write's lifecycle: the dialog stays open on a refusal, and a saved
  // write reports a failed follow-up read without undoing the save.
  async function write(run: () => Promise<unknown>, done: MessageKey): Promise<boolean> {
    setBusy(true);
    setError(null);
    setNote(null);
    try {
      await run();
      const read = await deps.refresh();
      setNote(read === "error" ? "settings.vault.write.readFailed" : done);
      return true;
    } catch (reason) {
      setError(messageFor(reason));
      return false;
    } finally {
      setBusy(false);
    }
  }

  function createEntry(input: VaultSet): Promise<boolean> {
    return write(() => deps.commands.command("vault_set", input), "vault.note.created");
  }

  function updateEntry(input: VaultUpdate): Promise<boolean> {
    return write(() => deps.commands.command("vault_update", input), "vault.note.updated");
  }

  function replaceValue(
    entry: string,
    change: Omit<CommandArgs<"vault_replace">, "entry">,
  ): Promise<boolean> {
    return write(
      () => deps.commands.command("vault_replace", { entry, ...change }),
      "vault.note.replaced",
    );
  }

  function removeEntry(entry: string): Promise<boolean> {
    return write(() => deps.commands.command("vault_remove", { entry }), "vault.note.removed");
  }

  // The MCP servers a call by this account would find a credential for. A
  // server that names none is not a credential and has no row here.
  const mcpWithCredential = createMemo(() =>
    mcpServers().filter(
      (server) => server.credential !== undefined && server.credential !== "none",
    ),
  );

  return {
    entries,
    status: deps.status,
    bots: deps.bots,
    query,
    setQuery,
    templateFilter,
    setTemplateFilter,
    botFilter,
    setBotFilter,
    repairOnly,
    setRepairOnly,
    filtering,
    clearFilters,
    visible,
    mcpServers: mcpWithCredential,
    mcpStatus,
    mcpError,
    refreshMcp: readMcp,
    busy,
    error,
    note,
    clearError: () => setError(null),
    clearNote: () => setNote(null),
    createEntry,
    updateEntry,
    replaceValue,
    removeEntry,
  };
}
