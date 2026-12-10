import type {
  CommandResultMap,
  EventKind,
  VaultEntry,
  VaultRequest,
  VaultUpdate,
} from "@/shared/api";

// The Vault slice of the fake Space's shared mutable state. It stays on `space`
// so tests can set and read it directly; this module owns its initialization,
// reset, in-flight answers, and command behavior.
export interface VaultState {
  // The Vault entries the caller holds, like vault_list answers, and the
  // credential requests that still wait for them.
  vaultEntries: VaultEntry[];
  vaultRequests: VaultRequest[];
  // The identifiers the fake Space gives the entries it saves.
  vaultSeq: number;
  // The answers the client sent, in order. The value is here because the test
  // reads the boundary: a real Space keeps it sealed and records none of it.
  vaultSubmits: { request: string; value: string }[];
  vaultDeclines: string[];
  vaultRemoves: string[];
  // The metadata changes the client sent, in order.
  vaultUpdates: VaultUpdate[];
  // The value replacements the client sent, in order. The value is here because
  // the test reads the boundary: a real Space seals it and records none of it.
  vaultReplacements: { entry: string; value: string }[];
  // The values the fake holds for its entries, so a test can read what a real
  // Space keeps sealed.
  vaultValues: Record<string, string>;
}

export function emptyVaultState(): VaultState {
  return {
    vaultEntries: [],
    vaultRequests: [],
    vaultSeq: 0,
    vaultSubmits: [],
    vaultDeclines: [],
    vaultRemoves: [],
    vaultUpdates: [],
    vaultReplacements: [],
    vaultValues: {},
  };
}

export function resetVault(space: VaultState): void {
  Object.assign(space, emptyVaultState());
}

export interface VaultSpace extends VaultState {
  account: { id: string };
  computer: { id: string };
  expiredCommands: string[];
}

export type VaultCommandName =
  | "vault_list"
  | "vault_remove"
  | "vault_update"
  | "vault_replace"
  | "vault_submit"
  | "vault_decline";

interface VaultDependencies {
  space: VaultSpace;
  botName: (id: string) => string;
  emit: (kind: EventKind, data: Record<string, unknown>, at?: string) => void;
  refuseCommand: (code: string, message: string) => Error;
}

export interface VaultDomain {
  // Ungated commands stay synchronous inside FakeCommands' async method. An
  // extra async wrapper here would add a microtask the tests can observe.
  command(
    name: VaultCommandName,
    args: unknown,
  ): CommandResultMap[VaultCommandName] | Promise<CommandResultMap[VaultCommandName]>;
  reset(): void;
  holdVaultList(): void;
  releaseVaultList(): void;
  useVault(entry: string, bot: string, at?: string): void;
  holdVault(): void;
  releaseVault(): void;
}

export function createVaultDomain({
  space,
  botName,
  emit,
  refuseCommand,
}: VaultDependencies): VaultDomain {
  // A Vault answer can be held open, so a test can act while the Space has not
  // answered the submit yet.
  let vaultGate: Promise<void> | null = null;
  let openVault: (() => void) | null = null;
  // The Vault read that names a Chat can be held open, so a test can see the Chat
  // before its Cards answer.
  let vaultListGate: Promise<void> | null = null;
  let openVaultList: (() => void) | null = null;

  function releaseVault(): void {
    openVault?.();
    openVault = null;
    vaultGate = null;
  }

  function releaseVaultList(): void {
    openVaultList?.();
    openVaultList = null;
    vaultListGate = null;
  }

  function list(asked: { chat?: string }): CommandResultMap["vault_list"] {
    // A read that names a Chat answers with that Chat's requests, answered ones
    // included; one that names none answers with what still waits. No answer
    // carries a value.
    const requests =
      asked.chat === undefined
        ? space.vaultRequests.filter((request) => !request.saved && !request.declined)
        : space.vaultRequests.filter((request) => request.chat === asked.chat);
    return {
      entries: space.vaultEntries.map((entry) => ({ ...entry })),
      requests: requests.map((request) => ({ ...request })),
    } satisfies CommandResultMap["vault_list"];
  }

  function submit(asked: { request: string; value: string }): CommandResultMap["vault_submit"] {
    const waiting = space.vaultRequests.find((request) => request.request === asked.request);
    if (!waiting) throw refuseCommand("not_found", "no such credential request");
    if (space.expiredCommands.includes("vault_submit"))
      return {
        request: waiting.request,
        run: waiting.run,
        user: space.account.id,
        status: "expired",
      } satisfies CommandResultMap["vault_submit"];
    // The request stays in the Chat's record with its answer, so opening the Chat
    // again still shows the saved Card.
    waiting.saved = true;
    // A save under a taken name replaces the entry the request names.
    if (waiting.replace) {
      space.vaultEntries = space.vaultEntries.filter((entry) => entry.entry !== waiting.replace);
    }
    space.vaultSeq += 1;
    const saved: VaultEntry = {
      entry: `e${space.vaultSeq}`,
      kind: waiting.kind,
      name: waiting.name,
      label: waiting.label,
      hint: waiting.purpose,
      bots: { chosen: [waiting.bot] },
      readable: true,
      last_used: null,
      owner: space.account.id,
    };
    space.vaultEntries = [...space.vaultEntries, saved];
    // The Space writes the save to the record; the value travels nowhere it
    // records.
    emit("neha.vault.saved", {
      entry: saved.entry,
      owner: saved.owner,
      kind: saved.kind,
      name: saved.name,
      label: saved.label,
      hint: saved.hint,
      bots: saved.bots,
      request: waiting.request,
      replaced: waiting.replace ?? null,
    });
    return {
      request: waiting.request,
      entry: saved.entry,
      run: waiting.run,
      user: space.account.id,
    } satisfies CommandResultMap["vault_submit"];
  }

  function decline(asked: { request: string }): CommandResultMap["vault_decline"] {
    const waiting = space.vaultRequests.find((request) => request.request === asked.request);
    if (!waiting) throw refuseCommand("not_found", "no such credential request");
    if (space.expiredCommands.includes("vault_decline"))
      return {
        request: waiting.request,
        run: waiting.run,
        user: space.account.id,
        status: "expired",
      } satisfies CommandResultMap["vault_submit"];
    waiting.declined = true;
    emit("neha.vault.declined", {
      request: waiting.request,
      run: waiting.run,
      user: space.account.id,
    });
    return {
      request: waiting.request,
      run: waiting.run,
      user: space.account.id,
    } satisfies CommandResultMap["vault_decline"];
  }

  return {
    reset() {
      releaseVault();
      releaseVaultList();
    },
    holdVaultList() {
      vaultListGate = new Promise<void>((resolve) => {
        openVaultList = resolve;
      });
    },
    releaseVaultList,
    // A Bot's action delivered one Vault entry: the record says so, and the
    // listing's last use moves to this delivery.
    useVault(entry: string, bot: string, at = "2026-01-01T00:00:00.000Z") {
      const known = space.vaultEntries.find((candidate) => candidate.entry === entry);
      if (known) known.last_used = { at, bot, bot_name: botName(bot) };
      emit("neha.vault.used", { entry, bot, computer: space.computer.id }, at);
    },
    holdVault() {
      vaultGate = new Promise<void>((resolve) => {
        openVault = resolve;
      });
    },
    releaseVault,
    command(
      name: VaultCommandName,
      args: unknown,
    ): CommandResultMap[VaultCommandName] | Promise<CommandResultMap[VaultCommandName]> {
      switch (name) {
        case "vault_list": {
          const asked = args as { chat?: string };
          // A Chat's Cards can be held open, so a test can see the Chat before
          // its Cards answer.
          if (asked.chat !== undefined && vaultListGate)
            return vaultListGate.then(() => list(asked));
          return list(asked);
        }
        case "vault_remove": {
          const asked = args as { entry: string };
          space.vaultRemoves.push(asked.entry);
          space.vaultEntries = space.vaultEntries.filter((entry) => entry.entry !== asked.entry);
          // The Space writes the removal to the record, so the page hears about
          // its own answer the way it hears about another client's.
          emit("neha.vault.removed", { entry: asked.entry });
          return {
            entry: asked.entry,
            user: space.account.id,
          } satisfies CommandResultMap["vault_remove"];
        }
        case "vault_update": {
          const asked = args as VaultUpdate;
          space.vaultUpdates.push(asked);
          // A change that names no field would change nothing, so the Space
          // refuses it rather than writing an event about nothing.
          if (asked.label == null && asked.hint == null && asked.bots == null) {
            throw refuseCommand("invalid_argument", "no field to change");
          }
          const entry = space.vaultEntries.find((known) => known.entry === asked.entry);
          if (!entry) throw refuseCommand("not_found", "no such Vault entry");
          // Only the named fields change; an absent one keeps the recorded value.
          if (asked.label !== undefined && asked.label !== null) entry.label = asked.label;
          if (asked.hint !== undefined && asked.hint !== null) entry.hint = asked.hint;
          if (asked.bots !== undefined && asked.bots !== null) entry.bots = asked.bots;
          // The Space writes the change to the record, so the page hears about its
          // own answer the way it hears about another client's.
          emit("neha.vault.updated", {
            entry: entry.entry,
            owner: entry.owner,
            label: entry.label,
            hint: entry.hint,
            bots: entry.bots,
            value_replaced: false,
          });
          return {
            entry: entry.entry,
            user: space.account.id,
          } satisfies CommandResultMap["vault_update"];
        }
        case "vault_replace": {
          const asked = args as { entry: string; value: string };
          space.vaultReplacements.push({ entry: asked.entry, value: asked.value });
          const entry = space.vaultEntries.find((known) => known.entry === asked.entry);
          if (!entry) throw refuseCommand("not_found", "no such Vault entry");
          space.vaultValues[asked.entry] = asked.value;
          // Replacing the value is the repair a needs-attention entry asked for:
          // the sealed value now opens.
          entry.readable = true;
          // The record states that the value changed, never the value.
          emit("neha.vault.updated", {
            entry: entry.entry,
            owner: entry.owner,
            label: entry.label,
            hint: entry.hint,
            bots: entry.bots,
            value_replaced: true,
          });
          return {
            entry: entry.entry,
            user: space.account.id,
          } satisfies CommandResultMap["vault_replace"];
        }
        case "vault_submit": {
          const asked = args as { request: string; value: string };
          space.vaultSubmits.push(asked);
          if (vaultGate) return vaultGate.then(() => submit(asked));
          return submit(asked);
        }
        case "vault_decline": {
          const asked = args as { request: string };
          space.vaultDeclines.push(asked.request);
          if (vaultGate) return vaultGate.then(() => decline(asked));
          return decline(asked);
        }
        default: {
          const unsupported: never = name;
          throw new Error(`the fake Space cannot answer ${unsupported}`);
        }
      }
    },
  };
}
