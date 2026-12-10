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
  switch (event.kind) {
    case "neha.group.grant_set":
    case "neha.group.grant_revoked":
    case "neha.group.bot_subscription_set": {
      // Grants and subscriptions are authority events: re-read the roster and
      // the active Group so a lost Read closes it and a new Grant appears.
      host.refreshGroups();
      return true;
    }
    case "neha.group.deleted": {
      const id = event.data.group;
      host.forgetGroup(id);
      if (host.read().activeGroup?.id === id) host.backToList();
      return true;
    }
    case "neha.group.board_set": {
      const data = event.data;
      const id = data.group;
      const current = host.read().groups.find((group) => group.id === id);
      if (!current) {
        host.refreshGroups();
        return true;
      }
      const group = { ...current };
      if (data.board !== undefined) group.board_id = data.board;
      else delete group.board_id;
      host.write(
        host.read().groups.map((known) => (known.id === id ? group : known)),
        host.read().activeGroup?.id === id ? group : undefined,
      );
      return true;
    }
    case "neha.group.canvas_saved": {
      // The event carries the whole Canvas: an open Canvas and the header's
      // dot follow the save without another read.
      const data = event.data;
      const id = data.group;
      const current = host.read().groups.find((group) => group.id === id);
      if (!current) {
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
    case "neha.group.created": {
      const data = event.data;
      const id = data.group;
      const owner = data.owner;
      const group: Group = {
        id,
        owner,
        name: data.name,
        created: event.at,
        members: [{ member: { kind: "user", id: owner } }],
        status: "idle",
        active_runs: [],
      };
      host.write([...host.read().groups.filter((known) => known.id !== id), group]);
      host.refreshGroups();
      return true;
    }
    case "neha.group.member_added": {
      const data = event.data;
      const id = data.group;
      const member = data.member;
      const current = host.read().groups.find((group) => group.id === id);
      if (!current) {
        host.refreshGroups();
        return true;
      }
      const members = current.members.filter(
        (known) => !(known.member.kind === member.kind && known.member.id === member.id),
      );
      members.push({
        member: { kind: member.kind, id: member.id },
        ...(member.kind === "bot" ? { added_by: data.added_by } : {}),
      });
      const group = { ...current, members };
      host.write(
        host.read().groups.map((known) => (known.id === id ? group : known)),
        host.read().activeGroup?.id === id ? group : undefined,
      );
      host.refreshGroups();
      return true;
    }
    case "neha.group.member_removed": {
      const data = event.data;
      const id = data.group;
      const member = data.member;
      const current = host.read().groups.find((group) => group.id === id);
      if (!current) {
        host.refreshGroups();
        return true;
      }
      const members = current.members.filter(
        (known) => !(known.member.kind === member.kind && known.member.id === member.id),
      );
      const group = { ...current, members };
      host.write(
        host.read().groups.map((known) => (known.id === id ? group : known)),
        host.read().activeGroup?.id === id ? group : undefined,
      );
      if (member.kind === "user" && member.id === host.accountId()) {
        host.forgetGroup(id);
        if (host.read().activeGroup?.id === id) host.backToList();
      }
      host.refreshGroups();
      return true;
    }
    default:
      return false;
  }
}

function applyTaskBoardEvent(host: GroupEventHost, event: RecordEvent): void {
  host.taskChanged();
  if (event.kind === "neha.group.board_set") {
    applyGroupEvent(host, event);
    return;
  }
  if (event.kind === "neha.board.deleted") {
    const board = event.data.board;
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
