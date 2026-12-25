// A solo container is a private conversation whose only human member is its
// owner. It carries the same trust as a 1:1 Chat: the owner's own Bot works
// there with lasting rules, while a second human member or a public role turns
// every answer one-time. Bots are ignored on purpose: they never change who the
// conversation belongs to.

import type { BoardView, Group, GroupMemberView, GroupRole } from "@/shared/api";

interface ContainerMembership {
  owner: string;
  everyone?: GroupRole;
  members: GroupMemberView[];
}

function soleHumanIs(container: ContainerMembership, account: string): boolean {
  const humans = container.members.filter((entry) => entry.member.kind === "user");
  return humans.length === 1 && humans[0]?.member.id === account;
}

// A private Group or Board the reader owns and is the only human member of.
// `everyone` makes it public, which is a shared container even with one member.
export function isSoloOwnerContainer(container: ContainerMembership, account: string): boolean {
  return (
    container.owner === account && container.everyone == null && soleHumanIs(container, account)
  );
}

// A solo Group is an unarchived private Group owned by the account with no
// public role and no second human member.
export function isSoloOwnerGroup(group: Group, account: string): boolean {
  return group.archived !== true && isSoloOwnerContainer(group, account);
}

// A standalone, non-archived Board may behave like a solo Group. A legacy
// attached Board and an archived Board keep one-time answers.
export function isSoloOwnerBoard(board: BoardView, account: string): boolean {
  return board.standalone && !board.archived && isSoloOwnerContainer(board, account);
}
