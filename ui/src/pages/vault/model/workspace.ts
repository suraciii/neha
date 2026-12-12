// The Vault workspace's state: the group and search the User chose, the one
// write in flight, and the read-only MCP servers that hold a credential. The
// entries themselves are the shell's shared Vault listing, refreshed by the
// record's events; this model narrows them and writes through the same
// commands.

import type { Accessor } from "solid-js";
import { createEffect, createMemo, createSignal } from "solid-js";
import type {
  CommandArgs,
  Commands,
  McpServer,
  VaultEntry,
  VaultSet,
  VaultUpdate,
} from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { vaultValueText } from "@/shared/lib/vault";
import { type VaultCategory, vaultCategoryOf } from "./templates";

/** What the shell's shared Vault read is doing. */
export type VaultReadStatus = "idle" | "loading" | "ready" | "error";

export interface VaultWorkspaceDeps {
  commands: Commands;
  // The shell's shared listing; the record's events refresh it.
  entries: Accessor<VaultEntry[]>;
  status: Accessor<VaultReadStatus>;
  // Library and MCP record events, which move the read-only MCP section.
  mcpEvents: Accessor<number>;
  // Reads the Vault and publishes its status.
  refresh: () => Promise<"ready" | "error" | "superseded">;
}

/** One group's size, as the category row counts it. */
export interface VaultCategoryCounts {
  all: number;
  login: number;
  contact: number;
  other: number;
}

// Whether an entry is readable at all. A record written before the flag says
// nothing, so it answers readable.
export function vaultReadable(entry: VaultEntry): boolean {
  return entry.readable !== false;
}

export function createVaultWorkspace(deps: VaultWorkspaceDeps) {
  const [query, setQuery] = createSignal("");
  const [category, setCategory] = createSignal<VaultCategory>("all");
  // The Bot a search is narrowed to, or an entry no Bot may use yet.
  const [botScope, setBotScope] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  // The message a refused write showed; the form keeps it until it closes.
  const [error, setError] = createSignal<string | null>(null);
  // Whether that refusal was a compare-and-set conflict, so the editor can
  // offer to load the Bots another client moved.
  const [conflict, setConflict] = createSignal(false);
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

  const chosenIds = (entry: VaultEntry): string[] =>
    entry.bots === "all" ? [] : (entry.bots.chosen ?? []);

  const matchesScope = (entry: VaultEntry): boolean => {
    const scope = botScope();
    if (scope === null) return true;
    // A search narrowed to "none" finds the entries no Bot may use yet.
    if (scope === "none") return entry.bots !== "all" && chosenIds(entry).length === 0;
    return entry.bots === "all" || chosenIds(entry).includes(scope);
  };

  const matchesQuery = (entry: VaultEntry): boolean => {
    const needle = query().trim().toLowerCase();
    if (needle === "") return true;
    // A readable value is part of what the User knows the entry by; a secret
    // never reaches this list, so searching the public values can never match
    // one.
    const readable = Object.values(entry.values ?? {}).map(vaultValueText);
    const text = [entry.name, entry.label, entry.hint, ...readable].join("\n").toLowerCase();
    return text.includes(needle);
  };

  // The entries the search and the Bot scope leave. Each category counts this
  // set, so a search that matches nothing still says where it looked.
  const sought = createMemo(() =>
    entries().filter((entry) => matchesQuery(entry) && matchesScope(entry)),
  );

  const counts = createMemo<VaultCategoryCounts>(() => {
    const out: VaultCategoryCounts = { all: 0, login: 0, contact: 0, other: 0 };
    for (const entry of sought()) {
      out.all += 1;
      out[vaultCategoryOf(entry)] += 1;
    }
    return out;
  });

  const visible = createMemo(() => {
    const group = category();
    return sought().filter((entry) => group === "all" || vaultCategoryOf(entry) === group);
  });

  // A group with entries keeps its tab even when the current kind is filtered.
  const hasOther = createMemo(() => entries().some((entry) => vaultCategoryOf(entry) === "other"));

  // Removing the last technical entry drops the Other group with it; the list
  // returns to All instead of resting on a group that no longer has a tab.
  createEffect(
    () => !hasOther() && category() === "other",
    (stale) => {
      if (stale) setCategory("all");
    },
  );

  const narrowed = createMemo(
    () => query().trim() !== "" || botScope() !== null || category() !== "all",
  );

  // Settings owns the initial Vault read. Only MCP data is local to this pane.
  createEffect(deps.mcpEvents, () => {
    void readMcp();
  });

  function clearNarrowing(): void {
    setQuery("");
    setBotScope(null);
    setCategory("all");
  }

  // Once the last entry disappears, a search or a group must not hide the next
  // one.
  createEffect(
    () => deps.status() === "ready" && entries().length === 0,
    (empty) => {
      if (empty) clearNarrowing();
    },
  );

  // A refused write stays in its form with the Space's words. A conflict —
  // another client changed the entry between the read and the write — reads
  // the listing again before showing the refusal, so the form and the rows
  // agree on what the Space holds now.
  function conflictMessage(reason: unknown): string | null {
    if (reason === null || typeof reason !== "object") return null;
    if (!("code" in reason) || (reason as { code?: unknown }).code !== "conflict") return null;
    const message = (reason as { message?: unknown }).message;
    return typeof message === "string" && message.trim() !== "" ? message : null;
  }

  // One write's lifecycle. The record refreshes the shared listing on its own
  // event, so a saved write reads the Vault once, not once per reader.
  async function write(run: () => Promise<unknown>, done: MessageKey): Promise<boolean> {
    setBusy(true);
    setError(null);
    setConflict(false);
    setNote(null);
    try {
      await run();
      setNote(done);
      return true;
    } catch (reason) {
      const conflict = conflictMessage(reason);
      if (conflict !== null) {
        setConflict(true);
        await deps.refresh();
      }
      setError(conflict ?? messageFor(reason));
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
    status: deps.status,
    entries,
    query,
    setQuery,
    category,
    setCategory,
    botScope,
    setBotScope,
    counts,
    hasOther,
    narrowed,
    visible,
    clearNarrowing,
    mcpServers: mcpWithCredential,
    mcpStatus,
    mcpError,
    refreshMcp: readMcp,
    busy,
    error,
    conflict,
    note,
    clearError: () => {
      setError(null);
      setConflict(false);
    },
    clearNote: () => setNote(null),
    createEntry,
    updateEntry,
    replaceValue,
    removeEntry,
  };
}
