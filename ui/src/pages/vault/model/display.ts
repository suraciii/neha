// What one Vault row reads: who may use the entry, when a Bot last used it,
// the readable fields it holds, and the environment variables its secrets
// arrive under. A value is never part of any of these.

import type { Bot, VaultBots, VaultEntry, VaultUse, VaultVariable } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { dayLabel, timeOfDay } from "@/shared/lib/format";
import { isSecretField } from "@/shared/lib/vault";
import { entrySchema } from "./templates";

// The Bots an entry allows when it allows only some of them. A Space written
// before the field answers no list.
export function chosenBotIds(bots: VaultBots): string[] {
  return bots === "all" ? [] : (bots.chosen ?? []);
}

// Who may use an entry. A deleted Bot stays in the record as a bare
// identifier, which is not a name a reader should meet, so the row names the
// Bots that still exist and says when none does.
export function vaultBotsLabel(bots: VaultBots, known: Bot[]): string {
  if (bots === "all") return t("vault.row.bots.all");
  const names = chosenBotIds(bots).flatMap((id) => {
    const bot = known.find((candidate) => candidate.id === id);
    return bot ? [bot.name] : [];
  });
  if (names.length === 0) return t("vault.row.bots.none");
  return t("vault.row.bots.chosen", { names: names.join(", ") });
}

// When one entry last reached a Bot. A Space written before the field answers
// no last use, and the row says nothing rather than claiming the entry was
// never used; a Bot that no longer exists leaves the time without a name.
export function vaultLastUsedLabel(lastUsed: VaultUse | null | undefined): string | null {
  if (lastUsed === undefined) return null;
  if (lastUsed === null) return t("vault.row.neverUsed");
  if (typeof lastUsed.at !== "string") return null;
  const day = dayLabel(lastUsed.at, locale());
  const clock = timeOfDay(lastUsed.at);
  if (day === "" || clock === "") return null;
  const time = `${day} · ${clock}`;
  return lastUsed.bot_name == null
    ? t("vault.row.lastUsed.unnamed", { time })
    : t("vault.row.lastUsed", { time, name: lastUsed.bot_name });
}

/** One readable field as the row shows it. */
export interface VaultShownValue {
  key: string;
  title: string;
  text: string;
}

// One value in the reader's words. A boolean reads as an answer rather than as
// the wire's word, and a number keeps the digits it was saved with.
export function vaultValueText(value: unknown): string {
  if (value === null || value === undefined) return "";
  if (typeof value === "boolean") {
    return value ? t("vault.value.true") : t("vault.value.false");
  }
  if (typeof value === "string") return value;
  if (typeof value === "number") return String(value);
  return JSON.stringify(value);
}

// The non-secret fields the entry holds, in the schema's declared order. A
// value the schema does not name is left out: only a shape the record declares
// is a field a reader should see.
export function vaultShownValues(entry: VaultEntry): VaultShownValue[] {
  const schema = entrySchema(entry);
  const values = entry.values ?? {};
  if (!schema) return [];
  const shown: VaultShownValue[] = [];
  for (const field of schema.fields) {
    if (isSecretField(field)) continue;
    if (!Object.hasOwn(values, field.key)) continue;
    const value = values[field.key];
    if (value === null || value === undefined) continue;
    shown.push({ key: field.key, title: field.title, text: vaultValueText(value) });
  }
  return shown;
}

// What one variable means, as the row's tooltip states it: a shell variable,
// or a file path a multi-line secret lands at.
export function vaultVariableHint(variable: VaultVariable): string {
  return variable.file
    ? t("vault.row.variable.file", { name: variable.variable })
    : t("vault.row.variable.env", { name: variable.variable });
}
