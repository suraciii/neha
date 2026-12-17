import type { Bot, Computer } from "@/shared/api";
import { t } from "@/shared/i18n";

// Only the owner's list knows pairing. A missing field (older servers, Bot
// snapshots) or an offline channel says nothing about a credential.
export function isCurrentComputer(computer: Computer): boolean {
  return computer.kind !== "local" || computer.paired !== false;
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
  const name = computer.name.trim();
  // The Hosted Space Computer has no name of its own; a Local Space machine
  // keeps the localized factory default until its owner renames it. Once
  // renamed, every surface shows the name the Space recorded.
  if (computer.space && computer.kind === "hosted") return t("computer.space");
  if (computer.space && name === "This computer") return t("computer.space");
  return name || t("computer.panel.title");
}

export function computerDisplayName(computer: Computer, computers: readonly Computer[]): string {
  const own = computers.find((peer) => peer.id === computer.id);
  if (!own) return recordName(computer);
  // An old pairing must not add a permanent suffix to the one usable machine.
  // Its existing Bot and grants still need an unambiguous name for removal.
  const peers = isCurrentComputer(own) ? computers.filter(isCurrentComputer) : computers;
  return distinctName(own, peers, recordName);
}

// The desktop shell runs on one operating system; a browser page only has its
// own platform hints. Trust the bridge's platform when it reports one, and
// fall back to the browser's platform and user agent otherwise.
export function isWindowsPlatform(): boolean {
  const bridge = window.nehaDesktop as { platform?: unknown } | undefined;
  const platform =
    typeof bridge?.platform === "string" && bridge.platform !== ""
      ? bridge.platform
      : navigator.platform;
  if (/^win/i.test(platform)) return true;
  if (typeof bridge?.platform === "string" && bridge.platform !== "") return false;
  return /Windows/i.test(navigator.userAgent);
}

// Whether a target Computer runs Windows. Prefer the machine's own path style
// so cross-device views (e.g. a phone inspecting a Windows PC, or a Windows
// browser inspecting a Mac) judge the Computer, not the viewer; fall back to
// the viewer's platform only for older servers that omit path_style.
export function isWindowsComputer(computer: {
  path_style?: Computer["path_style"] | null;
}): boolean {
  if (computer.path_style === "windows") return true;
  if (computer.path_style === "posix") return false;
  return isWindowsPlatform();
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
