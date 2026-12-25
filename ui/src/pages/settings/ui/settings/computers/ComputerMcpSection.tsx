// One Computer's local MCP servers: the list its daemon reported and the
// owner's add/edit/remove form. Opening the form reads the complete table
// first, so saving replaces the whole table without dropping `cwd` or the
// timeout overrides the form does not show. A refusal stays beside the draft.
import { createEffect, createMemo, createSignal, For, onSettled, Show, untrack } from "solid-js";
import type {
  Computer,
  ComputerMcpConfigResult,
  ComputerMcpServerConfig,
  McpServerInfo,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  mcpConfigErrorText,
  mcpStateKey,
  mcpToolsLabel,
  missingCapabilityExplanation,
} from "@/shared/lib/computers";
import { invalidArgumentReason, messageFor } from "@/shared/lib/errors";
import Button from "@/shared/ui/Button";
import { Field, Input, Textarea } from "@/shared/ui/Field";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SubpageFormFoot from "@/shared/ui/SubpageFormFoot";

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
}

interface EnvRow {
  id: number;
  key: string;
  value: string;
}

interface Draft {
  original: ComputerMcpServerConfig | null;
  name: string;
  command: string;
  args: string;
  env: EnvRow[];
}

type Editor = { mode: "add" } | { mode: "edit"; name: string };

// The latest answer the editor received, until the refreshed Computer record
// matches it. It keeps a save visible on the page before the round-trip that
// follows the daemon's inventory push lands.
interface AppliedConfig {
  computer: string;
  servers: ComputerMcpServerConfig[] | null;
  error: string | null;
}

function failureSentence(reason: unknown): string {
  const raw = invalidArgumentReason(reason) ?? messageFor(reason);
  const text = raw.trim();
  return mcpConfigErrorText(text === "" ? t("settings.computers.mcp.error.generic") : text);
}

export default function ComputerMcpSection(props: ComputerMcpSectionProps) {
  // Read the parent's Computer through an accessor so the section follows a
  // refreshed record instead of pinning the first object it rendered with.
  const computer = () => props.computer();
  const [editor, setEditor] = createSignal<Editor | null>(null);
  const [baseServers, setBaseServers] = createSignal<ComputerMcpServerConfig[]>([]);
  const [draft, setDraft] = createSignal<Draft | null>(null);
  // "add" | "edit:<name>" | "remove:<name>" | "save": the one pending action,
  // so a repeated press waits and every control reads one busy source.
  const [pending, setPending] = createSignal<string | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [formError, setFormError] = createSignal<string | null>(null);
  const [status, setStatus] = createSignal<string | null>(
    untrack(() => props.initialStatus?.() ?? null),
  );
  const [applied, setApplied] = createSignal<AppliedConfig | null>(null);
  const [armedRemove, setArmedRemove] = createSignal<string | null>(null);
  let envSeq = 0;
  let nameField: HTMLInputElement | undefined;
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
  const hasDaemon = () =>
    computer().kind === "local" ||
    (computer().kind === "hosted" && props.computeSupported === true);
  const editable = () =>
    !missingMcp() &&
    owner() &&
    hasDaemon() &&
    props.onGetMcpConfig !== undefined &&
    props.onSetMcpConfig !== undefined;

  // An open editor owns the reader's unfinished input. Tell the section's host
  // while it is open so a table that starts reporting cannot move the form.
  createEffect(
    () => editor() !== null,
    (editing) => {
      props.onEditingChange?.(editing);
    },
  );

  const recordServers = (): McpServerInfo[] => computer().mcp_servers ?? [];
  const appliedHere = () => {
    const current = applied();
    return current !== null && current.computer === computer().id ? current : null;
  };
  // The server rows to show: a successful save made this Computer's table
  // until the shared record catches up, keeping the state and tool count the
  // record already knows for an unchanged name.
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

  // Once the refreshed record carries the same server names and error, the
  // local snapshot has done its job and the record is the single source again.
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

  function closeEditor(restoreFocus = true) {
    setEditor(null);
    setDraft(null);
    setBaseServers([]);
    setFormError(null);
    setActionError(null);
    setArmedRemove(null);
    if (!restoreFocus) return;
    const target = returnFocus;
    returnFocus = null;
    queueMicrotask(() => {
      if (target?.isConnected) target.focus();
      else if (addButton?.isConnected) addButton.focus();
    });
  }

  async function openEditor(target: Editor, trigger: HTMLElement | null) {
    if (!editable() || working()) return;
    const key = target.mode === "add" ? "add" : `edit:${target.name}`;
    setPending(key);
    setActionError(null);
    setFormError(null);
    setStatus(null);
    setArmedRemove(null);
    returnFocus = trigger;
    try {
      const loaded = await readConfig();
      if (loaded === null) return;
      const original =
        target.mode === "edit"
          ? (loaded.servers.find((server) => server.name === target.name) ?? null)
          : null;
      const next: Draft =
        target.mode === "add"
          ? { original: null, name: "", command: "", args: "", env: [] }
          : {
              original,
              name: original?.name ?? target.name,
              command: original?.command ?? "",
              args: (original?.args ?? []).join("\n"),
              env: Object.entries(original?.env ?? {}).map(([name, value]) => ({
                id: ++envSeq,
                key: name,
                value,
              })),
            };
      setBaseServers(loaded.servers);
      setDraft(next);
      setEditor(target);
      // The daemon can report a broken configuration with no table to edit.
      // The form still opens so its owner can replace the broken file.
      if (loaded.error !== null) setActionError(mcpConfigErrorText(loaded.error));
    } catch (reason) {
      setActionError(errorOf(reason));
      returnFocus = null;
    } finally {
      setPending(null);
    }
  }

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
    // Start from the complete entry Get returned so `cwd` and the three
    // timeout overrides survive a round trip the form does not show.
    const server: ComputerMcpServerConfig = { ...(original ?? {}), name, command };
    // The one-argument-per-line textarea cannot represent empty arguments or
    // leading/trailing spaces losslessly. When the reader did not edit it, keep
    // the complete argument vector Get returned instead of normalizing it.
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
        // A refused table leaves the running configuration untouched, so the
        // draft stays open for another try and only the reason is shown.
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
      // Read the complete table before replacing it so every other server
      // keeps its `cwd` and timeout overrides.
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

  // Focus the name field as each editor opens, so a keyboard reader lands on
  // the first thing the form changes.
  createEffect(
    () => {
      const active = editor();
      return active === null ? null : active.mode === "add" ? "add" : `edit:${active.name}`;
    },
    (key) => {
      if (key !== null && key !== lastEditorKey) {
        queueMicrotask(() => {
          if (nameField?.isConnected) nameField.focus();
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
        <p class="computer-mcp__hint">{t("settings.computers.mcp.hint")}</p>
        <Show when={missingMcp()}>
          <p class="computer-mcp__missing" role="status">
            {missingCapabilityExplanation("computer_mcp")}
          </p>
        </Show>
        <Show when={!missingMcp()}>
          <Show when={shownError()}>
            {(error) => (
              <p class="computer-mcp__error" role="alert">
                {error()}
              </p>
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
                  {(server) => (
                    <li class="computer-mcp__row" data-mcp-server={server.name}>
                      <div class="computer-mcp__row-main">
                        <span class="computer-mcp__name">{server.name}</span>
                        <span class={`computer-mcp__state is-${server.state}`}>
                          {t(mcpStateKey(server.state))}
                        </span>
                        <span class="computer-mcp__tools">{mcpToolsLabel(server.tool_count)}</span>
                      </div>
                      <Show when={editable() && editor() === null}>
                        <div class="computer-mcp__row-actions">
                          <IconButton
                            icon="edit"
                            size="sm"
                            label={t("settings.rowAction", {
                              action: t("settings.computers.mcp.edit"),
                              name: server.name,
                            })}
                            disabled={working()}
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
                            actionVariant="ghost-danger"
                            actionSize="sm"
                            disabled={working()}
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
                  )}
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
                disabled={working()}
                loading={pending() === "add"}
                onClick={(event) => {
                  void openEditor({ mode: "add" }, event.currentTarget);
                }}
              >
                {configError() !== null
                  ? t("settings.computers.mcp.repair")
                  : t("settings.computers.mcp.add")}
              </Button>
            </div>
          </Show>
          <Show when={editor() !== null ? draft() : null}>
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
                        <Input
                          size="sm"
                          name={`mcp_env_value_${row().id}`}
                          ariaLabel={t("settings.computers.mcp.form.env.value")}
                          placeholder={t("settings.computers.mcp.form.env.valuePlaceholder")}
                          autocomplete="off"
                          spellcheck={false}
                          value={row().value}
                          disabled={saving()}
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
