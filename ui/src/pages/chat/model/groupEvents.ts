import type { Group, RecordEvent } from "@/shared/api";

export interface GroupEventHost {
  read(): { groups: Group[]; activeGroup: Group | null };
  write(groups: Group[], activeGroup?: Group): void;
  refreshGroups(): void;
  forgetGroup(id: string): void;
  backToList(): void;
  accountId(): string | null;
  taskChanged(): void;
}

function isGroupFoldEvent(kind: string): boolean {
  return (
    kind === "neha.group.created" ||
    kind === "neha.group.member_added" ||
    kind === "neha.group.member_removed" ||
    kind === "neha.group.grant_set" ||
    kind === "neha.group.grant_revoked" ||
    kind === "neha.group.bot_subscription_set" ||
    kind === "neha.group.canvas_saved" ||
    kind === "neha.group.deleted"
  );
}

function groupEventChangesTasks(kind: string): boolean {
  return (
    kind === "neha.group.grant_set" ||
    kind === "neha.group.grant_revoked" ||
    kind === "neha.group.deleted"
  );
}

function isTaskBoardEvent(kind: string): boolean {
  return (
    kind.startsWith("neha.task.") ||
    kind.startsWith("neha.board.") ||
    kind === "neha.group.board_set"
  );
}

// Membership events are authority events. The owner is implicit in created;
// every later member names whether it is a User or a Bot and who added it.
function applyGroupEvent(host: GroupEventHost, event: RecordEvent): boolean {
  const data = event.data;
  const id = typeof data.group === "string" ? data.group : null;
  if (!id) return false;
  if (
    event.kind === "neha.group.grant_set" ||
    event.kind === "neha.group.grant_revoked" ||
    event.kind === "neha.group.bot_subscription_set"
  ) {
    // Grants and subscriptions are authority events: re-read the roster and
    // the active Group so a lost Read closes it and a new Grant appears.
    host.refreshGroups();
    return true;
  }
  if (event.kind === "neha.group.deleted") {
    host.forgetGroup(id);
    if (host.read().activeGroup?.id === id) host.backToList();
    return true;
  }
  if (event.kind === "neha.group.board_set") {
    const current = host.read().groups.find((group) => group.id === id);
    if (!current) {
      host.refreshGroups();
      return true;
    }
    const group = { ...current };
    if (typeof data.board === "string") group.board_id = data.board;
    else delete group.board_id;
    host.write(
      host.read().groups.map((known) => (known.id === id ? group : known)),
      host.read().activeGroup?.id === id ? group : undefined,
    );
    return true;
  }
  if (event.kind === "neha.group.canvas_saved") {
    // The event carries the whole Canvas: an open Canvas and the header's
    // dot follow the save without another read.
    const current = host.read().groups.find((group) => group.id === id);
    if (!current || typeof data.revision !== "number" || typeof data.content !== "string") {
      host.refreshGroups();
      return true;
    }
    const group = {
      ...current,
      canvas: {
        revision: data.revision,
        content: data.content,
        updated_at: event.at,
        updated_by: event.author,
      },
      // A list carries presence instead of the body, so a clear has to remove
      // that mark here as soon as the event lands.
      canvas_present: data.content.trim() !== "",
    };
    host.write(
      host.read().groups.map((known) => (known.id === id ? group : known)),
      host.read().activeGroup?.id === id ? group : undefined,
    );
    return true;
  }
  if (event.kind === "neha.group.created") {
    const owner = typeof data.owner === "string" ? data.owner : null;
    const group: Group = {
      id,
      owner: owner ?? "",
      name: typeof data.name === "string" ? data.name : "",
      created: event.at,
      members: owner ? [{ member: { kind: "user", id: owner } }] : [],
      status: "idle",
      active_runs: [],
    };
    host.write([...host.read().groups.filter((known) => known.id !== id), group]);
    host.refreshGroups();
    return true;
  }
  const current = host.read().groups.find((group) => group.id === id);
  if (!current) {
    host.refreshGroups();
    return true;
  }
  const raw = data.member;
  const member =
    typeof raw === "object" && raw !== null ? (raw as { kind?: unknown; id?: unknown }) : null;
  if (!member || (member.kind !== "user" && member.kind !== "bot") || typeof member.id !== "string")
    return true;
  const added = event.kind === "neha.group.member_added";
  const members = current.members.filter(
    (known) => !(known.member.kind === member.kind && known.member.id === member.id),
  );
  if (added) {
    members.push({
      member: { kind: member.kind, id: member.id },
      ...(member.kind === "bot" && typeof data.added_by === "string"
        ? { added_by: data.added_by }
        : {}),
    });
  }
  const group = { ...current, members };
  host.write(
    host.read().groups.map((known) => (known.id === id ? group : known)),
    host.read().activeGroup?.id === id ? group : undefined,
  );
  if (!added && member.kind === "user" && member.id === host.accountId()) {
    host.forgetGroup(id);
    if (host.read().activeGroup?.id === id) host.backToList();
  }
  host.refreshGroups();
  return true;
}

function applyTaskBoardEvent(host: GroupEventHost, event: RecordEvent): void {
  const data = event.data ?? {};
  host.taskChanged();
  if (event.kind === "neha.group.board_set") {
    applyGroupEvent(host, event);
    return;
  }
  if (event.kind === "neha.board.deleted" && typeof data.board === "string") {
    const board = data.board;
    const nextGroups = host.read().groups.map((group) => {
      if (group.board_id !== board) return group;
      const next = { ...group };
      delete next.board_id;
      return next;
    });
    const activeGroup = host.read().activeGroup;
    const nextActive = activeGroup
      ? nextGroups.find((group) => group.id === activeGroup.id)
      : undefined;
    host.write(nextGroups, nextActive);
  }
}

export function applyGroupBoardEvent(host: GroupEventHost, event: RecordEvent): boolean {
  if (isTaskBoardEvent(event.kind)) {
    applyTaskBoardEvent(host, event);
    return true;
  }
  if (!isGroupFoldEvent(event.kind)) return false;
  if (groupEventChangesTasks(event.kind)) host.taskChanged();
  applyGroupEvent(host, event);
  return true;
}
