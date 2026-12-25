import type {
  CommandArgs,
  CommandResultMap,
  EventKind,
  VaultBots,
  VaultEntry,
  VaultFieldSpec,
  VaultKind,
  VaultRequest,
  VaultSchema,
  VaultSet,
  VaultSubmission,
  VaultTemplate,
  VaultUpdate,
  VaultVariable,
} from "@/shared/api";

// The arguments the fake Space reads from the generated command surface.
type VaultSubmitArgs = CommandArgs<"vault_submit">;
type VaultReplaceArgs = CommandArgs<"vault_replace">;

// The Vault slice of the fake Space's shared mutable state. It stays on `space`
// so tests can set and read it directly; this module owns its initialization,
// reset, in-flight answers, and command behavior.
export interface VaultState {
  // The Vault entries the caller holds, like vault_list answers, and the
  // credential requests that still wait for them.
  vaultEntries: VaultEntry[];
  vaultRequests: VaultRequest[];
  // The one-Run entries the caller saved; a listing hides them.
  vaultEphemeral: VaultEntry[];
  // The identifiers the fake Space gives the entries it saves.
  vaultSeq: number;
  // The answers the client sent, in order. The value is here because the test
  // reads the boundary: a real Space keeps it sealed and records none of it.
  vaultSubmits: VaultSubmitArgs[];
  // The scoped answers the client sent, in order. A Space from before the
  // scoped command refuses these, so the fake can model that too.
  vaultScopedSubmits: VaultSubmission[];
  // Whether this fake speaks the scoped answer shape.
  vaultScopedSupported: boolean;
  vaultDeclines: string[];
  vaultRemoves: string[];
  // The metadata changes the client sent, in order.
  vaultUpdates: VaultUpdate[];
  // The value replacements the client sent, in order. The value is here because
  // the test reads the boundary: a real Space seals it and records none of it.
  vaultReplacements: VaultReplaceArgs[];
  // The creations the client sent, in order.
  vaultSets: VaultSet[];
  // The values the fake holds for its entries, so a test can read what a real
  // Space keeps sealed.
  vaultValues: Record<string, string>;
  // The write-only fields the fake holds, by entry and schema key.
  vaultSecrets: Record<string, Record<string, string>>;
}

export function emptyVaultState(): VaultState {
  return {
    vaultEntries: [],
    vaultRequests: [],
    vaultEphemeral: [],
    vaultSeq: 0,
    vaultSubmits: [],
    vaultScopedSubmits: [],
    vaultScopedSupported: true,
    vaultDeclines: [],
    vaultRemoves: [],
    vaultUpdates: [],
    vaultReplacements: [],
    vaultSets: [],
    vaultValues: {},
    vaultSecrets: {},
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
  | "vault_set"
  | "vault_remove"
  | "vault_update"
  | "vault_replace"
  | "vault_submit"
  | "vault_submit_scoped"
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

// The four templates the product ships, as `vault_list` and `vault_set` carry
// them. Tests use them to build a structured request without restating the
// contract.
export const VAULT_SECRET_SCHEMA: VaultSchema = {
  type: "object",
  fields: [{ key: "value", title: "API key", type: "string", "x-secret": true, format: null }],
  required: ["value"],
};

export const VAULT_SSH_SCHEMA: VaultSchema = {
  type: "object",
  fields: [
    { key: "host", title: "Host", type: "string", format: null },
    { key: "port", title: "Port", type: "integer", default: 22 },
    { key: "username", title: "Username", type: "string", format: null },
    {
      key: "private_key",
      title: "Private key",
      type: "string",
      format: "multiline",
      "x-secret": true,
    },
    { key: "passphrase", title: "Passphrase", type: "string", "x-secret": true },
  ],
  required: ["host", "username"],
};

export const VAULT_LOGIN_SCHEMA: VaultSchema = {
  type: "object",
  fields: [
    { key: "url", title: "Site", type: "string", format: "uri" },
    { key: "username", title: "Username", type: "string", format: null },
    { key: "password", title: "Password", type: "string", "x-secret": true },
  ],
  required: ["url", "username", "password"],
};

export const VAULT_DATABASE_SCHEMA: VaultSchema = {
  type: "object",
  fields: [
    {
      key: "engine",
      title: "Engine",
      type: "string",
      format: null,
      enum: ["postgres", "mysql", "redis", "mongodb", "sqlite"],
    },
    { key: "host", title: "Host", type: "string", format: null },
    { key: "port", title: "Port", type: "integer", format: null },
    { key: "database", title: "Database", type: "string", format: null },
    { key: "username", title: "Username", type: "string", format: null },
    { key: "password", title: "Password", type: "string", "x-secret": true },
  ],
  required: ["host", "password"],
};

export const VAULT_CARD_SCHEMA: VaultSchema = {
  type: "object",
  fields: [
    {
      key: "card_number",
      title: "Card number",
      type: "string",
      format: "card_number",
      "x-secret": true,
    },
    { key: "exp_month", title: "Expiration month", type: "integer", format: null },
    { key: "exp_year", title: "Expiration year", type: "integer", format: null },
    { key: "cvv", title: "Security code", type: "string", format: null, "x-secret": true },
    { key: "cardholder_name", title: "Cardholder name", type: "string", format: null },
    { key: "billing_street", title: "Billing address", type: "string", format: null },
    { key: "billing_city", title: "City", type: "string", format: null },
    { key: "billing_postal", title: "Postal code", type: "string", format: null },
    { key: "billing_country", title: "Country", type: "string", format: null },
    { key: "brand", title: "Card network", type: "string", format: null },
    { key: "last4", title: "Last four digits", type: "string", format: null },
  ],
  required: ["card_number", "exp_month", "exp_year"],
};

function fakeCardBrand(digits: string): string {
  if (digits.startsWith("4")) return "Visa";
  if (/^3[47]/.test(digits)) return "American Express";
  if (/^5[1-5]/.test(digits)) return "Mastercard";
  if (digits.startsWith("62")) return "UnionPay";
  return "Card";
}

function withDerivedCardMetadata(
  template: VaultTemplate | null | undefined,
  values: Record<string, unknown> | null | undefined,
  secrets: Record<string, string> | null | undefined,
): Record<string, unknown> {
  const next: Record<string, unknown> = { ...(values ?? {}) };
  if (template === "card" && typeof secrets?.card_number === "string") {
    const digits = secrets.card_number.replace(/\D+/g, "");
    if (digits.length >= 4) {
      next.brand = fakeCardBrand(digits);
      next.last4 = digits.slice(-4);
    }
  }
  return next;
}

// The schema a built-in template resolves to, as the real Space's listing
// answers it. A custom entry carries its own schema instead.
export function vaultTemplateSchema(
  template: VaultTemplate | null | undefined,
): VaultSchema | null {
  switch (template) {
    case "secret":
      return VAULT_SECRET_SCHEMA;
    case "ssh":
      return VAULT_SSH_SCHEMA;
    case "login":
      return VAULT_LOGIN_SCHEMA;
    case "database":
      return VAULT_DATABASE_SCHEMA;
    case "card":
      return VAULT_CARD_SCHEMA;
    default:
      return null;
  }
}

// One structured credential request, with the fields a test usually wants.
// Overrides replace any field, including its schema and defaults.
export function structuredRequest(overrides: Partial<VaultRequest> = {}): VaultRequest {
  const request = overrides.request ?? "v1";
  return {
    request,
    run: overrides.run ?? "r1",
    chat: overrides.chat ?? "h1",
    bot: overrides.bot ?? "b1",
    kind: "secret",
    name: overrides.name ?? "prod-bastion",
    label: overrides.label ?? "Bastion SSH key",
    purpose: overrides.purpose ?? "Reach the production bastion.",
    template: overrides.template ?? "ssh",
    schema: overrides.schema ?? VAULT_SSH_SCHEMA,
    defaults: overrides.defaults ?? { host: "10.0.1.5", port: 22, username: "ubuntu" },
    replace: null,
    saved: false,
    declined: false,
    ...overrides,
  };
}

// The environment variables a saved entry derives from its name and schema:
// one per secret field, and a file path for a multiline secret.
export function vaultVariablesFor(
  name: string,
  schema: VaultSchema | null | undefined,
): VaultVariable[] {
  const prefix = name.toUpperCase().replace(/[^A-Z0-9]+/g, "_");
  const fields = schema?.fields ?? [];
  if (fields.length === 0) return [{ field: "value", variable: prefix, file: false }];
  return fields
    .filter((spec: VaultFieldSpec) => spec["x-secret"] === true)
    .map((spec) => {
      const field = spec.key;
      const variable = `${prefix}_${field.toUpperCase()}`;
      return spec.format === "multiline"
        ? { field, variable: `${variable}_FILE`, file: true }
        : { field, variable, file: false };
    });
}

// Whether two Bots choices name the same Bots, in any order.
function sameBots(left: VaultBots, right: VaultBots): boolean {
  if (left === "all" || right === "all") return left === right;
  if (left.chosen.length !== right.chosen.length) return false;
  const known = new Set(right.chosen);
  return left.chosen.every((id) => known.has(id));
}

function chosenBots(bots: VaultBots | null | undefined, bot: string): VaultBots {
  if (bots === undefined) return "all";
  if (bots === null) return "all";
  if (bots === "all") return "all";
  return bots;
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

  function saveEntry(input: {
    kind: VaultKind;
    name: string;
    label: string;
    hint: string;
    template?: VaultTemplate | null;
    schema?: VaultSchema | null;
    values?: Record<string, unknown> | null;
    bots: VaultBots;
    ephemeralRun?: string | null;
  }): VaultEntry {
    space.vaultSeq += 1;
    // A built-in template resolves to its schema on the listing, which is how
    // the real Space answers a reader that renders a form. A custom entry
    // carries the schema the caller declared.
    const schema = input.schema ?? vaultTemplateSchema(input.template);
    const entry: VaultEntry = {
      entry: `e${space.vaultSeq}`,
      kind: input.kind,
      name: input.name,
      label: input.label,
      hint: input.hint,
      bots: input.bots,
      readable: true,
      last_used: null,
      owner: space.account.id,
      template: input.template ?? null,
      schema,
      values: input.values ?? {},
      variables: input.template === "card" ? [] : vaultVariablesFor(input.name, schema),
      ephemeral_run: input.ephemeralRun ?? null,
    };
    if (entry.ephemeral_run) space.vaultEphemeral.push(entry);
    else space.vaultEntries = [...space.vaultEntries, entry];
    return entry;
  }

  function list(asked: { chat?: string }): CommandResultMap["vault_list"] {
    // A read that names a Chat answers with that Chat's requests, answered ones
    // included; one that names none answers with what still waits. No answer
    // carries a value. A one-Run entry never reaches the listing.
    const requests =
      asked.chat === undefined
        ? space.vaultRequests.filter(
            (request) => !request.saved && !request.declined && request.granted_entry == null,
          )
        : space.vaultRequests.filter((request) => request.chat === asked.chat);
    return {
      entries: space.vaultEntries
        .filter((entry) => entry.ephemeral_run == null)
        .map((entry) => ({ ...entry })),
      requests: requests.map((request) => ({ ...request })),
    } satisfies CommandResultMap["vault_list"];
  }

  function set(asked: VaultSet): CommandResultMap["vault_set"] {
    space.vaultSets.push(asked);
    if (asked.kind !== "secret") throw refuseCommand("invalid_argument", "only a secret is saved");
    const entry = saveEntry({
      kind: asked.kind,
      name: asked.name,
      label: asked.label,
      hint: asked.hint,
      template: asked.template ?? null,
      schema: asked.schema ?? null,
      values: withDerivedCardMetadata(asked.template, asked.values, asked.secrets),
      bots: chosenBots(asked.bots, ""),
    });
    if (typeof asked.value === "string") space.vaultValues[entry.entry] = asked.value;
    if (asked.secrets) space.vaultSecrets[entry.entry] = { ...asked.secrets };
    emit("neha.vault.saved", {
      entry: entry.entry,
      owner: entry.owner,
      kind: entry.kind,
      name: entry.name,
      label: entry.label,
      hint: entry.hint,
      bots: entry.bots,
      template: entry.template ?? null,
      // The record keeps a custom schema and names none for a built-in: the
      // listing is what resolves a built-in template's fields.
      schema: asked.schema ?? null,
      values: entry.values ?? null,
    });
    return { entry: entry.entry, user: space.account.id };
  }

  function submit(asked: VaultSubmission): CommandResultMap["vault_submit"] {
    const waiting = space.vaultRequests.find((request) => request.request === asked.request);
    if (!waiting) throw refuseCommand("not_found", "no such credential request");
    if (
      space.expiredCommands.includes("vault_submit") ||
      space.expiredCommands.includes("vault_submit_scoped")
    )
      return {
        request: waiting.request,
        run: waiting.run,
        user: space.account.id,
        status: "expired",
      } satisfies CommandResultMap["vault_submit"];
    // A chosen saved entry answers the request without a new value: the entry
    // is granted to the requesting Bot for this Run or from now on.
    if (asked.grant) {
      if (waiting.ephemeral_only) {
        throw refuseCommand("invalid_argument", "one-off requests cannot grant a saved entry");
      }
      const granted = space.vaultEntries.find((entry) => entry.entry === asked.grant?.entry);
      if (!granted) throw refuseCommand("not_found", "no such Vault entry");
      if (asked.grant.persistent && granted.bots !== "all") {
        const chosen = new Set(granted.bots.chosen);
        chosen.add(waiting.bot);
        granted.bots = { chosen: [...chosen] };
      }
      waiting.granted_entry = granted.entry;
      emit("neha.vault.request_granted", {
        request: waiting.request,
        run: waiting.run,
        entry: granted.entry,
        bot: waiting.bot,
        persistent: asked.grant.persistent,
      });
      return {
        request: waiting.request,
        entry: granted.entry,
        run: waiting.run,
        user: space.account.id,
        granted: true,
      } satisfies CommandResultMap["vault_submit"];
    }
    // The request stays in the Chat's record with its answer, so opening the Chat
    // again still shows the saved Card.
    waiting.saved = true;
    // A save under a taken name replaces the entry the request names.
    if (waiting.replace) {
      space.vaultEntries = space.vaultEntries.filter((entry) => entry.entry !== waiting.replace);
    }
    const ephemeral = asked.ephemeral === true || waiting.ephemeral_only === true;
    const saved = saveEntry({
      kind: waiting.kind,
      name: waiting.name,
      label: waiting.label,
      hint: waiting.purpose,
      template: waiting.template ?? null,
      schema: waiting.schema ?? null,
      values: asked.values ?? null,
      bots: { chosen: [waiting.bot] },
      ephemeralRun: ephemeral ? waiting.run : null,
    });
    if (typeof asked.value === "string") space.vaultValues[saved.entry] = asked.value;
    if (asked.secrets) space.vaultSecrets[saved.entry] = { ...asked.secrets };
    // The Space writes the save to the record; the values travel nowhere it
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
      template: saved.template ?? null,
      schema: waiting.schema ?? null,
      values: saved.values ?? null,
      ephemeral_run: saved.ephemeral_run ?? null,
    });
    return {
      request: waiting.request,
      entry: saved.entry,
      run: waiting.run,
      user: space.account.id,
      ephemeral: ephemeral,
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
        case "vault_set": {
          return set(args as VaultSet);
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
          if (
            asked.label == null &&
            asked.hint == null &&
            asked.bots == null &&
            asked.values == null
          ) {
            throw refuseCommand("invalid_argument", "no field to change");
          }
          const entry = space.vaultEntries.find((known) => known.entry === asked.entry);
          if (!entry) throw refuseCommand("not_found", "no such Vault entry");
          // A write that names the Bots it last read is refused when another
          // client moved them, so the form can refresh and show the change.
          if (
            asked.expected_bots !== undefined &&
            asked.expected_bots !== null &&
            !sameBots(asked.expected_bots, entry.bots)
          ) {
            throw refuseCommand("conflict", "the Vault entry's Bots changed");
          }
          // Only the named fields change; an absent one keeps the recorded value.
          if (asked.label !== undefined && asked.label !== null) entry.label = asked.label;
          if (asked.hint !== undefined && asked.hint !== null) entry.hint = asked.hint;
          if (asked.bots !== undefined && asked.bots !== null) entry.bots = asked.bots;
          if (asked.values !== undefined && asked.values !== null) {
            const next: Record<string, unknown> = { ...(entry.values ?? {}) };
            for (const [key, value] of Object.entries(asked.values)) {
              if (value === null) delete next[key];
              else next[key] = value;
            }
            entry.values = next;
          }
          // The Space writes the change to the record, so the page hears about its
          // own answer the way it hears about another client's.
          emit("neha.vault.updated", {
            entry: entry.entry,
            owner: entry.owner,
            label: entry.label,
            hint: entry.hint,
            bots: entry.bots,
            values: entry.values ?? null,
            value_replaced: false,
          });
          return {
            entry: entry.entry,
            user: space.account.id,
          } satisfies CommandResultMap["vault_update"];
        }
        case "vault_replace": {
          const asked = args as VaultReplaceArgs;
          space.vaultReplacements.push(asked);
          const entry = space.vaultEntries.find((known) => known.entry === asked.entry);
          if (!entry) throw refuseCommand("not_found", "no such Vault entry");
          if (typeof asked.value === "string") space.vaultValues[asked.entry] = asked.value;
          if (asked.secrets) {
            space.vaultSecrets[asked.entry] = {
              ...(space.vaultSecrets[asked.entry] ?? {}),
              ...asked.secrets,
            };
            entry.values = withDerivedCardMetadata(entry.template, entry.values, asked.secrets);
          }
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
          // The older shape every Space reads: one value, saved for good.
          const asked = args as VaultSubmitArgs;
          space.vaultSubmits.push(asked);
          const submission: VaultSubmission = {
            request: asked.request,
            value: asked.value ?? "",
            ephemeral: false,
          };
          if (vaultGate) return vaultGate.then(() => submit(submission));
          return submit(submission);
        }
        case "vault_submit_scoped": {
          // A Space from before the scoped shape refuses the command instead
          // of saving its answer with the wrong scope.
          if (!space.vaultScopedSupported) {
            throw refuseCommand(
              "unknown_command",
              "this Space does not know the vault_submit_scoped command",
            );
          }
          const asked = args as VaultSubmission;
          space.vaultScopedSubmits.push(asked);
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
