import { createSignal } from "solid-js";
import type { Bot, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";

// Only the owner's list knows pairing. A missing field (older servers, Bot
// snapshots) or an offline channel says nothing about a credential.
export function isCurrentComputer(computer: Computer): boolean {
  return computer.kind !== "local" || computer.paired !== false;
}

// A nickname is a display preference, not a change to the daemon, Computer
// record, or tool target. Never look it up by machine name or for a shared
// Bot's Home that isn't in the viewer's own list.
const [revision, revise] = createSignal(0);
function aliasKey(computer: Computer): string {
  return `neha.computerAlias.${computer.owner}.${computer.id}`;
}

export function localComputerAlias(computer: Computer): string | null {
  if (computer.kind !== "local") return null;
  revision();
  try {
    return localStorage.getItem(aliasKey(computer))?.trim() || null;
  } catch {
    return null;
  }
}

export function setLocalComputerAlias(computer: Computer, name: string): boolean {
  if (computer.kind !== "local") return false;
  const value = name.trim();
  try {
    if (!value || value === computer.name) localStorage.removeItem(aliasKey(computer));
    else localStorage.setItem(aliasKey(computer), value);
  } catch {
    return false;
  }
  revise((current) => current + 1);
  return true;
}

function comparable(name: string): string {
  return name.normalize("NFKC").trim().replace(/\s+/gu, " ").toLowerCase();
}

// Time-ordered IDs start alike. Use the shortest useful tail that actually
// distinguishes these objects, never the position of a row in a sorted list.
export function distinctName<T extends { id: string }>(
  item: T,
  peers: readonly T[],
  label: (item: T) => string,
): string {
  const name = label(item);
  const key = comparable(name);
  const others = peers
    .filter((peer) => peer.id !== item.id)
    .map((peer) => ({ id: peer.id, key: comparable(label(peer)) }));
  const same = others.filter((peer) => peer.key === key);
  if (same.length === 0) return name;
  let width = 4;
  // A literal name may itself look like a generated label. Widen the tail
  // rather than repeating it as a second suffix.
  while (
    width < item.id.length &&
    (same.some((peer) => peer.id.slice(-width) === item.id.slice(-width)) ||
      others.some((peer) => peer.key === comparable(`${name} · ${item.id.slice(-width)}`)))
  ) {
    width++;
  }
  const base = `${name} · ${item.id.slice(-width)}`;
  let unique = base;
  let n = 1;
  while (others.some((peer) => peer.key === comparable(unique))) unique = `${base} (${++n})`;
  return unique;
}

function recordName(computer: Computer): string {
  // A default Local record is literally named "This computer" even when
  // viewed from another machine. Only the desktop bridge can make that claim.
  if (computer.space) return t("computer.space");
  return computer.name.trim() || t("computer.panel.title");
}

function computerName(computer: Computer): string {
  return localComputerAlias(computer) ?? recordName(computer);
}

export function computerDisplayName(computer: Computer, computers: readonly Computer[]): string {
  const own = computers.find((peer) => peer.id === computer.id);
  if (!own) return recordName(computer);
  // An old pairing must not add a permanent suffix to the one usable machine.
  // Its existing Bot and grants still need an unambiguous name for removal.
  const peers = isCurrentComputer(own) ? computers.filter(isCurrentComputer) : computers;
  return distinctName(own, peers, computerName);
}

// Whether a Bot's Home Computer is a Local Computer. A Bot whose Computer this
// reader cannot list, or whose Home is Hosted or SSH, is not called Local.
export function botHomeIsLocal(
  bot: Pick<Bot, "computer">,
  computers: readonly Computer[],
): boolean {
  return computers.some((known) => known.id === bot.computer && known.kind === "local");
}

type NamedBot = Pick<Bot, "id" | "name" | "computer">;

export function botDisplayName(
  bot: NamedBot,
  bots: readonly NamedBot[],
  computers: readonly Computer[],
): string {
  const peers = bots.filter((peer) => comparable(peer.name) === comparable(bot.name));
  if (!peers.some((peer) => peer.id !== bot.id)) return bot.name;
  if (peers.every((peer) => peer.computer === bot.computer)) {
    return distinctName(bot, bots, (peer) => peer.name);
  }
  return distinctName(bot, bots, (peer) => {
    if (comparable(peer.name) !== comparable(bot.name)) return peer.name;
    const home = computers.find((known) => known.id === peer.computer);
    if (!home || !isCurrentComputer(home)) return peer.name;
    return `${peer.name} · ${computerDisplayName(home, computers)}`;
  });
}

// Approval, activity and trace rows must agree, including when only a name
// map or an old record's opaque target is available.
export function computerNameOf(
  id: string,
  computers: Computer[] | undefined,
  names: Record<string, string> | undefined,
): string | null {
  if (computers === undefined && names === undefined) return null;
  const known = computers?.find((computer) => computer.id === id);
  if (known && computers) return computerDisplayName(known, computers);
  return names?.[id]?.trim() || id.trim() || null;
}
