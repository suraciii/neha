// One Computer's local MCP servers: the list its daemon reported, inline live
// connection testing, JSON/command quick-fill, and the owner's add/edit/remove
// form. Opening the form reads the complete table first, so saving replaces the
// whole table without dropping `cwd` or the timeout overrides the form does not
// show. A refusal stays beside the draft.
import { createEffect, createMemo, createSignal, For, onSettled, Show, untrack } from "solid-js";
import type {
  Computer,
  ComputerMcpConfigResult,
  ComputerMcpServerConfig,
  ComputerMcpTestResult,
  McpServerInfo,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  cleanMcpError,
  mcpConfigErrorText,
  mcpStateKey,
  mcpToolsLabel,
  missingCapabilityExplanation,
  parseMcpSnippet,
  supportsComputerMcp,
} from "@/shared/lib/computers";
import { invalidArgumentReason, messageFor } from "@/shared/lib/errors";
import { openShortcutLayer } from "@/shared/lib/interaction";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import { Field, Input, Textarea } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PasswordInput from "@/shared/ui/PasswordInput";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";
import { computerMcpDraftRequest, consumeComputerMcpDraft } from "../../../model/route";

export interface ComputerMcpSectionProps {
  computer: () => Computer;
  accountId?: string;
  busy?: boolean;
  computeSupported?: boolean;
  /** Whether this section is holding an unsaved edit, so its host can keep it
   *  where the reader is working instead of moving it between folds. */
  onEditingChange?: (editing: boolean) => void;
  /** Carry the saved confirmation across a fold -> first-screen promotion. */
  initialStatus?: () => string | null;
  focusAddOnMount?: () => boolean;
  onSavedNotice?: (status: string) => void;
  onNoticeConsumed?: () => void;
  onGetMcpConfig?: (computer: Computer) => Promise<ComputerMcpConfigResult>;
  onSetMcpConfig?: (
    computer: Computer,
    servers: ComputerMcpServerConfig[],
  ) => Promise<ComputerMcpConfigResult>;
  onTestMcp?: (computer: Computer, server: string) => Promise<ComputerMcpTestResult>;
}

interface EnvRow {
  id: number;
  key: string;
  value: string;
}

interface Draft {
  original: ComputerMcpServerConfig | null;
  /** Preserved non-form fields from a parsed JSON snippet (cwd, timeouts). */
  extra: Partial<
    Pick<
      ComputerMcpServerConfig,
      "cwd" | "idle_timeout_secs" | "startup_timeout_secs" | "call_timeout_secs"
    >
  >;
  name: string;
  command: string;
  args: string;
  env: EnvRow[];
}

type Editor = { mode: "add" } | { mode: "edit"; name: string } | { mode: "paste" };

interface AppliedConfig {
  computer: string;
  servers: ComputerMcpServerConfig[] | null;
  error: string | null;
}

interface ServerTestFeedback {
  connected: boolean;
  toolCount: number;
  toolNames: string[];
  error: string | null;
}

const PASTE_PLACEHOLDER =
  '{\n  "mcpServers": {\n    "playwright": { "command": "npx", "args": ["-y", "@playwright/mcp@latest"] }\n  }\n}';

function failureSentence(reason: unknown): string {
  const raw = invalidArgumentReason(reason) ?? messageFor(reason);
  const text = raw.trim();
  return mcpConfigErrorText(text === "" ? t("settings.computers.mcp.error.generic") : text);
}

function testErrorText(reason: unknown): string {
  const raw = invalidArgumentReason(reason) ?? messageFor(reason);
  const text = raw.trim();
  return text === "" ? t("settings.computers.mcp.test.failedGeneric") : cleanMcpError(text);
}

export default function ComputerMcpSection(props: ComputerMcpSectionProps) {
  // Read the parent's Computer through an accessor so the section follows a
  // refreshed record instead of pinning the first object it rendered with.
  const computer = () => props.computer();
  const [editor, setEditor] = createSignal<Editor | null>(null);
  const [baseServers, setBaseServers] = createSignal<ComputerMcpServerConfig[]>([]);
  const [draft, setDraft] = createSignal<Draft | null>(null);
  // Paste-JSON / command quick-fill state.
  const [pasteText, setPasteText] = createSignal("");
  const [pasteCandidates, setPasteCandidates] = createSignal<ComputerMcpServerConfig[]>([]);
  const [pasteSelected, setPasteSelected] = createSignal<Record<string, boolean>>({});
  // "add" | "paste" | "edit:<name>" | "remove:<name>" | "test:<name>" | "save":
  // the one pending action, so a repeated press waits and every control reads
  // one busy source.
  const [pending, setPending] = createSignal<string | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [formError, setFormError] = createSignal<string | null>(null);
  const [pasteNotice, setPasteNotice] = createSignal<string | null>(null);
  const [status, setStatus] = createSignal<string | null>(
    untrack(() => props.initialStatus?.() ?? null),
  );
  const [applied, setApplied] = createSignal<AppliedConfig | null>(null);
  const [armedRemove, setArmedRemove] = createSignal<string | null>(null);
  const [testResults, setTestResults] = createSignal<Record<string, ServerTestFeedback>>({});
  let envSeq = 0;
  let nameField: HTMLInputElement | undefined;
  let pasteField: HTMLTextAreaElement | undefined;
  let addButton: HTMLButtonElement | undefined;
  let returnFocus: HTMLElement | null = null;
  let lastEditorKey: string | null = null;

  onSettled(() => {
    const focusAdd = untrack(() => props.focusAddOnMount?.() === true);
    const carried = untrack(() => props.initialStatus?.() ?? null);
    if (carried !== null || focusAdd) props.onNoticeConsumed?.();
    if (focusAdd) {
      queueMicrotask(() => {
        const active = document.activeElement;
        if (addButton?.isConnected && (active === null || active === document.body)) {
          addButton.focus();
        }
      });
    }
  });

  const working = () => props.busy === true || pending() !== null;
  const saving = () => pending() === "save";
  const missingMcp = () => (computer().missing_capabilities ?? []).includes("computer_mcp");
  const owner = () => props.accountId !== undefined && computer().owner === props.accountId;
  // A Local Computer and a worker-backed Hosted Computer have a daemon channel
  // to edit over. A process-local Hosted Computer runs inside the Space and
  // offers no form; the Space refuses the command if a caller still sends it.
  const hasDaemon = () => supportsComputerMcp(computer(), props.computeSupported === true);
  const editable = () =>
    !missingMcp() &&
    owner() &&
    hasDaemon() &&
    props.onGetMcpConfig !== undefined &&
    props.onSetMcpConfig !== undefined;

  const sectionHint = () => {
    if (computer().kind === "local") return t("settings.computers.mcp.hint.local");
    if (computer().kind === "hosted" && props.computeSupported === true) {
      return t("settings.computers.mcp.hint.hosted");
    }
    return t("settings.computers.mcp.hint");
  };

  // An open editor owns the reader's unfinished input. Tell the section's host
  // while it is open so a table that starts reporting cannot move the form.
  createEffect(
    () => editor() !== null,
    (editing) => {
      props.onEditingChange?.(editing);
    },
  );

  // Reset per-server test feedback and pending state when switching Computers.
  createEffect(
    () => computer().id,
    (_, previous) => {
      if (previous !== undefined) {
        setTestResults({});
        setPending(null);
      }
    },
  );

  const recordServers = (): McpServerInfo[] => computer().mcp_servers ?? [];
  const appliedHere = () => {
    const current = applied();
    return current !== null && current.computer === computer().id ? current : null;
  };
  const displayedServers = createMemo<McpServerInfo[]>(() => {
    const override = appliedHere();
    if (override?.servers != null) {
      const known = new Map(recordServers().map((server) => [server.name, server]));
      return override.servers.map(
        (server) => known.get(server.name) ?? { name: server.name, state: "idle" as const },
      );
    }
    return recordServers();
  });
  const reported = () => appliedHere()?.servers != null || computer().mcp_servers !== undefined;
  const configError = () => {
    const override = appliedHere();
    if (override !== null) return override.error;
    const recorded = computer().mcp_error;
    return recorded !== undefined && recorded !== "" ? recorded : null;
  };
  const shownError = () => {
    const local = formError() ?? actionError();
    if (local !== null) return local;
    const failed = configError();
    return failed === null ? null : mcpConfigErrorText(failed);
  };

  createEffect(
    () => {
      const current = applied();
      return current === null
        ? null
        : {
            current,
            id: computer().id,
            names: recordServers()
              .map((server) => server.name)
              .sort(),
            error: (computer().mcp_error ?? null) || null,
          };
    },
    (state) => {
      if (state === null) return;
      const { current, id, names, error } = state;
      if (current.computer !== id) {
        setApplied(null);
        return;
      }
      if (current.servers !== null) {
        const saved = current.servers.map((server) => server.name).sort();
        const sameNames =
          names.length === saved.length && names.every((name, index) => name === saved[index]);
        if (sameNames && error === current.error) setApplied(null);
      } else if (error === current.error) {
        setApplied(null);
      }
    },
  );

  function errorOf(reason: unknown): string {
    return failureSentence(reason);
  }

  function draftFromServer(
    server: ComputerMcpServerConfig,
    original: ComputerMcpServerConfig | null,
  ): Draft {
    return {
      original,
      extra: {
        ...(server.cwd !== undefined ? { cwd: server.cwd } : {}),
        ...(server.idle_timeout_secs !== undefined
          ? { idle_timeout_secs: server.idle_timeout_secs }
          : {}),
        ...(server.startup_timeout_secs !== undefined
          ? { startup_timeout_secs: server.startup_timeout_secs }
          : {}),
        ...(server.call_timeout_secs !== undefined
          ? { call_timeout_secs: server.call_timeout_secs }
          : {}),
      },
      name: server.name,
      command: server.command,
      args: (server.args ?? []).join("\n"),
      env: Object.entries(server.env ?? {}).map(([name, value]) => ({
        id: ++envSeq,
        key: name,
        value,
      })),
    };
  }

  async function readConfig(): Promise<{
    servers: ComputerMcpServerConfig[];
    error: string | null;
  } | null> {
    const read = props.onGetMcpConfig;
    if (read === undefined) return null;
    const result = await read(computer());
    const failure = result.error?.trim() ?? "";
    return {
      servers: result.servers ?? [],
      error: failure === "" ? null : (result.error ?? failure),
    };
  }

  function clearPasteState() {
    setPasteText("");
    setPasteCandidates([]);
    setPasteSelected({});
    setPasteNotice(null);
  }

  function closeEditor(restoreFocus = true) {
    setEditor(null);
    setDraft(null);
    setBaseServers([]);
    setFormError(null);
    setActionError(null);
    setArmedRemove(null);
    clearPasteState();
    if (!restoreFocus) return;
    const target = returnFocus;
    returnFocus = null;
    queueMicrotask(() => {
      if (target?.isConnected) target.focus();
      else if (addButton?.isConnected) addButton.focus();
    });
  }

  function applyParsedSnippet(raw: string, existing: ComputerMcpServerConfig[]): boolean {
    const parsed = parseMcpSnippet(raw);
    setFormError(null);
    setPasteNotice(null);
    if (parsed.kind === "empty") {
      setFormError(t("settings.computers.mcp.paste.error.empty"));
      return false;
    }
    if (parsed.kind === "invalid") {
      setFormError(t("settings.computers.mcp.paste.error.invalid"));
      return false;
    }
    if (parsed.kind === "remote_only") {
      const firstUrl = parsed.remoteUrls[0]?.url ?? "";
      setPasteCandidates([]);
      setPasteSelected({});
      setPasteNotice(t("settings.computers.mcp.paste.remoteOnly", { url: firstUrl }));
      return false;
    }
    if (parsed.servers.length === 1) {
      const only = parsed.servers[0];
      if (!only) return false;
      setDraft(draftFromServer(only, null));
      setEditor({ mode: "add" });
      setPasteText("");
      setPasteCandidates([]);
      setPasteSelected({});
      if (parsed.remoteUrls.length > 0) {
        setPasteNotice(
          t(
            parsed.remoteUrls.length === 1
              ? "settings.computers.mcp.paste.remoteSkipped.one"
              : "settings.computers.mcp.paste.remoteSkipped.other",
            { count: parsed.remoteUrls.length },
          ),
        );
      }
      return true;
    }
    const existingNames = new Set(existing.map((entry) => entry.name));
    const selection: Record<string, boolean> = {};
    for (const candidate of parsed.servers) {
      // Non-conflicting entries are checked by default; existing names stay
      // unchecked so importing never silently overwrites a configured server.
      selection[candidate.name] = !existingNames.has(candidate.name);
    }
    setPasteCandidates(parsed.servers);
    setPasteSelected(selection);
    if (parsed.remoteUrls.length > 0) {
      setPasteNotice(
        t(
          parsed.remoteUrls.length === 1
            ? "settings.computers.mcp.paste.remoteSkipped.one"
            : "settings.computers.mcp.paste.remoteSkipped.other",
          { count: parsed.remoteUrls.length },
        ),
      );
    }
    return true;
  }

  async function openEditor(target: Editor, trigger: HTMLElement | null, initialSnippet?: string) {
    if (!editable() || working()) return;
    const key =
      target.mode === "add" ? "add" : target.mode === "paste" ? "paste" : `edit:${target.name}`;
    setPending(key);
    setActionError(null);
    setFormError(null);
    setStatus(null);
    setArmedRemove(null);
    clearPasteState();
    returnFocus = trigger;
    try {
      const loaded = await readConfig();
      if (loaded === null) return;
      setBaseServers(loaded.servers);
      if (loaded.error !== null) setActionError(mcpConfigErrorText(loaded.error));
      if (target.mode === "paste") {
        setDraft(null);
        setEditor({ mode: "paste" });
        if (initialSnippet !== undefined && initialSnippet.trim() !== "") {
          setPasteText(initialSnippet);
          applyParsedSnippet(initialSnippet, loaded.servers);
        }
        return;
      }
      const original =
        target.mode === "edit"
          ? (loaded.servers.find((server) => server.name === target.name) ?? null)
          : null;
      const next: Draft =
        target.mode === "add"
          ? { original: null, extra: {}, name: "", command: "", args: "", env: [] }
          : original !== null
            ? draftFromServer(original, original)
            : { original: null, extra: {}, name: target.name, command: "", args: "", env: [] };
      setDraft(next);
      setEditor(target);
    } catch (reason) {
      setActionError(errorOf(reason));
      returnFocus = null;
    } finally {
      setPending(null);
    }
  }

  // Pressing Escape while an inline MCP form (add, edit, or paste) is open
  // dismisses only that form instead of closing the entire Computer detail page.
  createEffect(
    () => editor() !== null,
    (open) => {
      if (!open) return;
      const layer = {
        id: "computer-mcp-editor",
        close: () => {
          if (saving()) release = openShortcutLayer(layer);
          else closeEditor();
        },
      };
      let release = openShortcutLayer(layer);
      return () => release();
    },
  );

  // Consume a one-shot draft handoff from Plugins → Manual add targeting this
  // Computer: prefill the add form (1 server) or multi-server import checklist
  // (2+ servers), never auto-saving.
  createEffect(
    () => {
      const request = computerMcpDraftRequest();
      if (request === null || request.computer !== computer().id) return null;
      return {
        request,
        canEdit: editable(),
        busy: working(),
        missing: missingMcp(),
        online: computer().online,
      };
    },
    (pendingDraft) => {
      if (pendingDraft === null) return;
      if (pendingDraft.busy) return;
      if (!consumeComputerMcpDraft(pendingDraft.request.request)) return;
      if (!pendingDraft.canEdit) return;
      if (!pendingDraft.online) {
        setActionError(
          untrack(() =>
            computer().asleep
              ? t("settings.computers.mcp.asleep")
              : t("settings.computers.mcp.offline"),
          ),
        );
        return;
      }
      const snippet = pendingDraft.request.snippet;
      untrack(() => {
        if (snippet !== undefined && snippet.trim() !== "") {
          void openEditor({ mode: "paste" }, null, snippet);
        } else {
          void openEditor({ mode: "add" }, null);
        }
      });
    },
  );

  function patchDraft(write: Partial<Draft>) {
    setDraft((current) => (current === null ? null : { ...current, ...write }));
  }

  function addEnvRow() {
    setDraft((current) =>
      current === null
        ? null
        : { ...current, env: [...current.env, { id: ++envSeq, key: "", value: "" }] },
    );
  }

  function updateEnvRow(id: number, field: "key" | "value", value: string) {
    setDraft((current) =>
      current === null
        ? null
        : {
            ...current,
            env: current.env.map((row) => (row.id === id ? { ...row, [field]: value } : row)),
          },
    );
  }

  function removeEnvRow(id: number) {
    setDraft((current) =>
      current === null ? null : { ...current, env: current.env.filter((row) => row.id !== id) },
    );
  }

  function nextServerOf(current: Draft): ComputerMcpServerConfig | null {
    const name = current.name.trim();
    const original = current.original;
    const command =
      original !== null && current.command === original.command
        ? original.command
        : current.command.trim();
    if (name === "") {
      setFormError(t("settings.computers.mcp.error.nameRequired"));
      return null;
    }
    if (command === "") {
      setFormError(t("settings.computers.mcp.error.commandRequired"));
      return null;
    }
    const originalName = current.original?.name ?? null;
    if (baseServers().some((server) => server.name === name && server.name !== originalName)) {
      setFormError(t("settings.computers.mcp.error.duplicate"));
      return null;
    }
    const rows = current.env.filter((row) => row.key.trim() !== "" || row.value !== "");
    if (rows.some((row) => row.key.trim() === "")) {
      setFormError(t("settings.computers.mcp.error.envKey"));
      return null;
    }
    // Start from the complete entry Get (or parsed JSON) returned so `cwd` and
    // the three timeout overrides survive a round trip the form does not show.
    const server: ComputerMcpServerConfig = {
      ...(original ?? current.extra),
      name,
      command,
    };
    const originalArgsText = (original?.args ?? []).join("\n");
    const argsUnchanged = original !== null && current.args === originalArgsText;
    if (!argsUnchanged) {
      const args = current.args
        .split("\n")
        .map((line) => line.trim())
        .filter((line) => line !== "");
      if (args.length > 0) server.args = args;
      else delete server.args;
    }
    if (rows.length > 0) {
      const env: Record<string, string> = {};
      for (const row of rows) env[row.key.trim()] = row.value;
      server.env = env;
    } else {
      delete server.env;
    }
    return server;
  }

  async function saveEditor() {
    const current = draft();
    const write = props.onSetMcpConfig;
    const targetComputer = computer();
    if (current === null || write === undefined || working()) return;
    const next = nextServerOf(current);
    if (next === null) return;
    const originalName = current.original?.name ?? null;
    const base = baseServers();
    let replaced = false;
    const servers = base.map((server) => {
      if (originalName !== null && server.name === originalName) {
        replaced = true;
        return next;
      }
      return server;
    });
    if (!replaced) servers.push(next);
    setPending("save");
    setFormError(null);
    setActionError(null);
    setStatus(null);
    try {
      const result = await write(targetComputer, servers);
      const failure = result.error?.trim() ?? "";
      if (failure !== "") {
        setApplied({
          computer: targetComputer.id,
          servers: null,
          error: result.error ?? failure,
        });
        setFormError(mcpConfigErrorText(result.error ?? failure));
        return;
      }
      const savedMessage = t("settings.computers.mcp.saved");
      setApplied({ computer: targetComputer.id, servers: result.servers ?? [], error: null });
      setTestResults((existing) => {
        const copy = { ...existing };
        if (originalName !== null) delete copy[originalName];
        delete copy[next.name];
        return copy;
      });
      setStatus(savedMessage);
      props.onSavedNotice?.(savedMessage);
      closeEditor(false);
      queueMicrotask(() => {
        if (addButton?.isConnected) addButton.focus();
      });
    } catch (reason) {
      setFormError(errorOf(reason));
    } finally {
      setPending(null);
    }
  }

  const selectedImportCount = createMemo(
    () => pasteCandidates().filter((entry) => pasteSelected()[entry.name] === true).length,
  );
  const existingServerNames = createMemo(() => new Set(baseServers().map((entry) => entry.name)));

  async function importSelectedCandidates() {
    const write = props.onSetMcpConfig;
    const targetComputer = computer();
    if (write === undefined || working()) return;
    const chosen = pasteCandidates().filter((entry) => pasteSelected()[entry.name] === true);
    if (chosen.length === 0) {
      setFormError(t("settings.computers.mcp.paste.error.noneSelected"));
      return;
    }
    const chosenByName = new Map(chosen.map((entry) => [entry.name, entry]));
    const merged: ComputerMcpServerConfig[] = [];
    for (const existing of baseServers()) {
      const replacement = chosenByName.get(existing.name);
      if (replacement !== undefined) {
        merged.push(replacement);
        chosenByName.delete(existing.name);
      } else {
        merged.push(existing);
      }
    }
    for (const added of chosenByName.values()) merged.push(added);

    setPending("save");
    setFormError(null);
    setActionError(null);
    setStatus(null);
    try {
      const result = await write(targetComputer, merged);
      const failure = result.error?.trim() ?? "";
      if (failure !== "") {
        setApplied({
          computer: targetComputer.id,
          servers: null,
          error: result.error ?? failure,
        });
        setFormError(mcpConfigErrorText(result.error ?? failure));
        return;
      }
      const savedMessage = t("settings.computers.mcp.saved");
      setApplied({ computer: targetComputer.id, servers: result.servers ?? [], error: null });
      setTestResults((existing) => {
        const copy = { ...existing };
        for (const entry of chosen) delete copy[entry.name];
        return copy;
      });
      setStatus(savedMessage);
      props.onSavedNotice?.(savedMessage);
      closeEditor(false);
      queueMicrotask(() => {
        if (addButton?.isConnected) addButton.focus();
      });
    } catch (reason) {
      setFormError(errorOf(reason));
    } finally {
      setPending(null);
    }
  }

  async function removeServer(server: McpServerInfo) {
    const write = props.onSetMcpConfig;
    const targetComputer = computer();
    if (!editable() || write === undefined || working()) return;
    setPending(`remove:${server.name}`);
    setActionError(null);
    setFormError(null);
    setStatus(null);
    try {
      const loaded = await readConfig();
      if (loaded === null) {
        setArmedRemove(null);
        return;
      }
      if (loaded.error !== null) {
        setActionError(mcpConfigErrorText(loaded.error));
        setArmedRemove(null);
        return;
      }
      const remaining = loaded.servers.filter((entry) => entry.name !== server.name);
      const result = await write(targetComputer, remaining);
      const failure = result.error?.trim() ?? "";
      if (failure !== "") {
        setApplied({
          computer: targetComputer.id,
          servers: null,
          error: result.error ?? failure,
        });
        setArmedRemove(null);
        return;
      }
      setApplied({ computer: targetComputer.id, servers: result.servers ?? [], error: null });
      setTestResults((existing) => {
        const copy = { ...existing };
        delete copy[server.name];
        return copy;
      });
      setStatus(t("settings.computers.mcp.saved"));
      setArmedRemove(null);
      queueMicrotask(() => {
        if (addButton?.isConnected) addButton.focus();
      });
    } catch (reason) {
      setActionError(errorOf(reason));
      setArmedRemove(null);
    } finally {
      setPending(null);
    }
  }

  async function testServer(server: McpServerInfo) {
    const runTest = props.onTestMcp;
    const targetComputer = computer();
    if (!editable() || runTest === undefined || working()) return;
    setPending(`test:${server.name}`);
    setActionError(null);
    setFormError(null);
    setStatus(null);
    setArmedRemove(null);
    try {
      const result = await runTest(targetComputer, server.name);
      if (computer().id !== targetComputer.id) return;
      setTestResults((existing) => ({
        ...existing,
        [server.name]: {
          connected: result.connected,
          toolCount: result.tool_count,
          toolNames: result.tools.slice(0, 6).map((tool) => tool.name),
          error: result.connected
            ? null
            : result.error !== undefined && result.error.trim() !== ""
              ? cleanMcpError(result.error)
              : t("settings.computers.mcp.test.failedGeneric"),
        },
      }));
    } catch (reason) {
      if (computer().id !== targetComputer.id) return;
      setTestResults((existing) => ({
        ...existing,
        [server.name]: {
          connected: false,
          toolCount: 0,
          toolNames: [],
          error: testErrorText(reason),
        },
      }));
    } finally {
      if (computer().id === targetComputer.id) setPending(null);
    }
  }

  // Focus the leading field as each editor opens, so a keyboard reader lands on
  // the first thing the form changes.
  createEffect(
    () => {
      const active = editor();
      return active === null
        ? null
        : active.mode === "add"
          ? "add"
          : active.mode === "paste"
            ? "paste"
            : `edit:${active.name}`;
    },
    (key) => {
      if (key !== null && key !== lastEditorKey) {
        queueMicrotask(() => {
          if (key === "paste") {
            if (pasteField?.isConnected) pasteField.focus();
          } else if (nameField?.isConnected) {
            nameField.focus();
          }
        });
      }
      lastEditorKey = key;
    },
  );

  return (
    <section class="computer-mcp" aria-label={t("settings.computers.mcp.title")}>
      <div class="computer-mcp__head">
        <h3 class="computer-mcp__title">{t("settings.computers.mcp.title")}</h3>
      </div>
      <div class="computer-mcp__body">
        <p class="computer-mcp__hint">{sectionHint()}</p>
        <Show when={missingMcp()}>
          <p class="computer-mcp__missing" role="status">
            {missingCapabilityExplanation("computer_mcp")}
          </p>
        </Show>
        <Show when={!missingMcp()}>
          <Show when={shownError()}>
            {(error) => (
              <Banner tone="error" role="alert" class="computer-mcp__error">
                {error()}
              </Banner>
            )}
          </Show>
          <Show when={status()}>
            {(message) => (
              <p class="computer-mcp__status" role="status">
                {message()}
              </p>
            )}
          </Show>
          <Show
            when={reported()}
            fallback={<p class="computer-mcp__unknown">{t("settings.computers.mcp.unknown")}</p>}
          >
            <Show
              when={displayedServers().length > 0}
              fallback={
                <Show when={configError() === null && actionError() === null}>
                  <p class="computer-mcp__empty">{t("settings.computers.mcp.empty")}</p>
                </Show>
              }
            >
              <ul class="computer-mcp__list">
                <For each={displayedServers()}>
                  {(server) => {
                    const feedback = () => testResults()[server.name] ?? null;
                    return (
                      <li class="computer-mcp__row" data-mcp-server={server.name}>
                        <div class="computer-mcp__row-main">
                          <span class="computer-mcp__name">{server.name}</span>
                          <span class={`computer-mcp__state is-${server.state}`}>
                            {t(mcpStateKey(server.state))}
                          </span>
                          <span class="computer-mcp__tools">
                            {mcpToolsLabel(server.tool_count)}
                          </span>
                        </div>
                        <Show when={feedback()}>
                          {(result) => (
                            <div
                              class={`computer-mcp__test-result ${
                                result().connected ? "is-ok" : "is-error"
                              }`}
                              role={result().connected ? "status" : "alert"}
                              data-mcp-test-result={server.name}
                            >
                              <Show
                                when={result().connected}
                                fallback={<span>{result().error}</span>}
                              >
                                <span>
                                  {result().toolCount === 1
                                    ? t("settings.computers.mcp.test.ok.one")
                                    : t("settings.computers.mcp.test.ok.other", {
                                        count: result().toolCount,
                                      })}
                                </span>
                                <Show when={result().toolNames.length > 0}>
                                  <span class="computer-mcp__test-tools mono">
                                    {result().toolNames.join(", ")}
                                    {result().toolCount > result().toolNames.length ? "…" : ""}
                                  </span>
                                </Show>
                              </Show>
                            </div>
                          )}
                        </Show>
                        <Show when={editable() && editor() === null}>
                          <div class="computer-mcp__row-actions">
                            <Show when={props.onTestMcp !== undefined}>
                              <Button
                                variant="quiet"
                                size="sm"
                                ariaLabel={t("settings.rowAction", {
                                  action: t("settings.computers.mcp.test"),
                                  name: server.name,
                                })}
                                disabled={working() || !computer().online}
                                loading={pending() === `test:${server.name}`}
                                onClick={() => void testServer(server)}
                              >
                                {t("settings.computers.mcp.test")}
                              </Button>
                            </Show>
                            <IconButton
                              icon="edit"
                              size="sm"
                              label={t("settings.rowAction", {
                                action: t("settings.computers.mcp.edit"),
                                name: server.name,
                              })}
                              disabled={working() || !computer().online}
                              loading={pending() === `edit:${server.name}`}
                              onClick={(event) => {
                                void openEditor(
                                  { mode: "edit", name: server.name },
                                  event.currentTarget,
                                );
                              }}
                            />
                            <InlineConfirm
                              armed={armedRemove() === server.name}
                              label={t("settings.computers.mcp.remove")}
                              ariaLabel={t("settings.rowAction", {
                                action: t("settings.computers.mcp.remove"),
                                name: server.name,
                              })}
                              confirmLabel={t("settings.computers.mcp.remove.confirm", {
                                name: server.name,
                              })}
                              hint={t("settings.computers.mcp.remove.hint")}
                              actionVariant="quiet"
                              actionSize="sm"
                              disabled={working() || !computer().online}
                              fallback={() => addButton ?? null}
                              onArm={() => {
                                setActionError(null);
                                setFormError(null);
                                setStatus(null);
                                setArmedRemove(server.name);
                              }}
                              onCancel={() => setArmedRemove(null)}
                              onConfirm={() => removeServer(server)}
                            />
                          </div>
                        </Show>
                      </li>
                    );
                  }}
                </For>
              </ul>
            </Show>
          </Show>
          <Show when={editable() && editor() === null}>
            <div class="computer-mcp__actions">
              <Button
                variant="quiet"
                size="sm"
                icon="plus"
                ref={(element) => {
                  addButton = element;
                }}
                disabled={working() || !computer().online}
                loading={pending() === "add"}
                onClick={(event) => {
                  void openEditor({ mode: "add" }, event.currentTarget);
                }}
              >
                {configError() !== null
                  ? t("settings.computers.mcp.repair")
                  : t("settings.computers.mcp.add")}
              </Button>
              <Button
                variant="quiet"
                size="sm"
                disabled={working() || !computer().online}
                loading={pending() === "paste"}
                onClick={(event) => {
                  void openEditor({ mode: "paste" }, event.currentTarget);
                }}
              >
                {t("settings.computers.mcp.paste.action")}
              </Button>
            </div>
          </Show>
          <Show when={editor()?.mode === "paste"}>
            <form
              class="computer-mcp__form computer-mcp__paste"
              aria-label={t("settings.computers.mcp.paste.title")}
              onSubmit={(event) => {
                event.preventDefault();
                if (pasteCandidates().length > 0) {
                  void importSelectedCandidates();
                } else {
                  applyParsedSnippet(pasteText(), baseServers());
                }
              }}
            >
              <h4 class="computer-mcp__form-title">{t("settings.computers.mcp.paste.title")}</h4>
              <Field
                label={t("settings.computers.mcp.paste.label")}
                hint={t("settings.computers.mcp.paste.hint")}
              >
                <Textarea
                  ref={(element) => {
                    pasteField = element;
                  }}
                  class="mono"
                  name="mcp_paste_snippet"
                  rows={5}
                  spellcheck={false}
                  placeholder={PASTE_PLACEHOLDER}
                  value={pasteText()}
                  disabled={saving()}
                  onInput={(event) => {
                    setPasteText(event.currentTarget.value);
                    setPasteCandidates([]);
                    setPasteSelected({});
                    setPasteNotice(null);
                    setFormError(null);
                  }}
                />
              </Field>
              <Show when={pasteNotice()}>
                {(notice) => <Banner tone="info">{notice()}</Banner>}
              </Show>
              <Show when={pasteCandidates().length > 0}>
                <div class="computer-mcp__import" data-mcp-paste-import="">
                  <span class="field__label">
                    {t("settings.computers.mcp.paste.importHeading", {
                      count: pasteCandidates().length,
                    })}
                  </span>
                  <ul class="computer-mcp__import-list">
                    <For each={pasteCandidates()}>
                      {(candidate) => {
                        const conflict = () => existingServerNames().has(candidate.name);
                        const checked = () => pasteSelected()[candidate.name] === true;
                        const envCount = () => Object.keys(candidate.env ?? {}).length;
                        return (
                          <li class="computer-mcp__import-row">
                            <Checkbox
                              class="computer-mcp__import-label"
                              checked={checked()}
                              disabled={saving()}
                              onChange={(isChecked) =>
                                setPasteSelected((current) => ({
                                  ...current,
                                  [candidate.name]: isChecked,
                                }))
                              }
                            >
                              <span class="computer-mcp__import-text">
                                <span class="computer-mcp__import-head">
                                  <span class="computer-mcp__name">{candidate.name}</span>
                                  <Show when={conflict()}>
                                    <Badge>{t("settings.computers.mcp.paste.conflict")}</Badge>
                                  </Show>
                                </span>
                                <span class="computer-mcp__import-meta mono">
                                  {candidate.command}
                                  {(candidate.args?.length ?? 0) > 0
                                    ? ` ${candidate.args?.join(" ")}`
                                    : ""}
                                  {envCount() > 0
                                    ? ` · ${t("settings.computers.mcp.paste.envCount", {
                                        count: envCount(),
                                      })}`
                                    : ""}
                                </span>
                              </span>
                            </Checkbox>
                          </li>
                        );
                      }}
                    </For>
                  </ul>
                </div>
              </Show>
              <Show
                when={pasteCandidates().length > 0}
                fallback={
                  <SubpageFormFoot
                    cancelLabel={t("common.cancel")}
                    onCancel={() => closeEditor()}
                    confirmLabel={t("settings.computers.mcp.paste.parse")}
                    confirmDisabled={pasteText().trim() === ""}
                    busy={saving()}
                    onConfirm={() => {
                      applyParsedSnippet(pasteText(), baseServers());
                    }}
                  />
                }
              >
                <SubpageFormFoot
                  cancelLabel={t("common.cancel")}
                  onCancel={() => closeEditor()}
                  confirmLabel={t("settings.computers.mcp.paste.import", {
                    count: selectedImportCount(),
                  })}
                  confirmDisabled={selectedImportCount() === 0}
                  busy={saving()}
                  onConfirm={() => void importSelectedCandidates()}
                />
              </Show>
            </form>
          </Show>
          <Show when={editor() !== null && editor()?.mode !== "paste" ? draft() : null}>
            {(current) => (
              <form
                class="computer-mcp__form"
                aria-label={
                  editor()?.mode === "edit"
                    ? t("settings.computers.mcp.form.edit")
                    : t("settings.computers.mcp.form.add")
                }
                onSubmit={(event) => {
                  event.preventDefault();
                  void saveEditor();
                }}
              >
                <h4 class="computer-mcp__form-title">
                  {editor()?.mode === "edit"
                    ? t("settings.computers.mcp.form.edit")
                    : t("settings.computers.mcp.form.add")}
                </h4>
                <Show when={pasteNotice()}>
                  {(notice) => <Banner tone="info">{notice()}</Banner>}
                </Show>
                <Field label={t("settings.computers.mcp.form.name")}>
                  <Input
                    ref={(element) => {
                      nameField = element;
                    }}
                    name="mcp_server_name"
                    maxlength={64}
                    autocomplete="off"
                    spellcheck={false}
                    value={current().name}
                    disabled={saving()}
                    onInput={(event) => patchDraft({ name: event.currentTarget.value })}
                  />
                </Field>
                <Field label={t("settings.computers.mcp.form.command")}>
                  <Input
                    name="mcp_server_command"
                    autocomplete="off"
                    spellcheck={false}
                    value={current().command}
                    disabled={saving()}
                    onInput={(event) => patchDraft({ command: event.currentTarget.value })}
                  />
                </Field>
                <Field
                  label={t("settings.computers.mcp.form.args")}
                  hint={t("settings.computers.mcp.form.args.hint")}
                >
                  <Textarea
                    name="mcp_server_args"
                    rows={3}
                    spellcheck={false}
                    value={current().args}
                    disabled={saving()}
                    onInput={(event) => patchDraft({ args: event.currentTarget.value })}
                  />
                </Field>
                <div class="computer-mcp__env">
                  <div class="computer-mcp__env-head">
                    <span class="field__label">{t("settings.computers.mcp.form.env")}</span>
                    <span class="field__hint">{t("settings.computers.mcp.form.env.hint")}</span>
                  </div>
                  <For each={current().env} keyed={false}>
                    {(row) => (
                      <div class="computer-mcp__env-row">
                        <Input
                          size="sm"
                          name={`mcp_env_key_${row().id}`}
                          ariaLabel={t("settings.computers.mcp.form.env.key")}
                          placeholder={t("settings.computers.mcp.form.env.keyPlaceholder")}
                          autocomplete="off"
                          spellcheck={false}
                          value={row().key}
                          disabled={saving()}
                          onInput={(event) =>
                            updateEnvRow(row().id, "key", event.currentTarget.value)
                          }
                        />
                        <PasswordInput
                          size="sm"
                          name={`mcp_env_value_${row().id}`}
                          ariaLabel={t("settings.computers.mcp.form.env.value")}
                          placeholder={t("settings.computers.mcp.form.env.valuePlaceholder")}
                          autocomplete="off"
                          spellcheck={false}
                          value={row().value}
                          disabled={saving()}
                          showLabel={t("common.showSecret")}
                          hideLabel={t("common.hideSecret")}
                          onInput={(event) =>
                            updateEnvRow(row().id, "value", event.currentTarget.value)
                          }
                        />
                        <IconButton
                          icon="x"
                          label={t("settings.computers.mcp.form.env.remove")}
                          size="sm"
                          tone="danger-hover"
                          disabled={saving()}
                          onClick={() => removeEnvRow(row().id)}
                        />
                      </div>
                    )}
                  </For>
                  <Button
                    variant="quiet"
                    size="sm"
                    icon="plus"
                    disabled={saving()}
                    onClick={addEnvRow}
                  >
                    {t("settings.computers.mcp.form.env.add")}
                  </Button>
                </div>
                <SubpageFormFoot
                  cancelLabel={t("common.cancel")}
                  onCancel={() => closeEditor()}
                  confirmLabel={t("common.save")}
                  busy={saving()}
                  onConfirm={() => void saveEditor()}
                />
              </form>
            )}
          </Show>
        </Show>
      </div>
    </section>
  );
}
