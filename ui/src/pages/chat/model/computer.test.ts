import { beforeEach, describe, expect, it } from "vitest";

import type { Computer } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import {
  computerCanControl,
  computerKind,
  computerLabel,
  localComputerCanControl,
  sshState,
  sshStateWithReason,
} from "./computer";

const accountId = space.account.id;
const bot = { ...space.bot, owner: accountId };
const computer = {
  ...space.computer,
  owner: accountId,
  kind: "local",
  online: true,
  screen: true,
  supports_local_viewing: true,
  supports_local_control: true,
};

// The SSH Computer the Space signs in to itself: its endpoint and connection
// state are the owner's to read.
const sshComputer: Computer = {
  ...computer,
  id: "s1",
  kind: "ssh",
  workspace: "/srv/app",
  screen: false,
  supports_local_viewing: false,
  supports_local_control: false,
  supports_grants: false,
  supports_full_access: false,
  supports_cli_bridges: false,
  ssh: {
    host: "build.example.com",
    port: 2222,
    username: "ada",
    host_key_fingerprint: "SHA256:abc",
    auth_kind: "private_key",
    read_only: false,
  },
  ssh_status: "ready",
};

beforeEach(() => setLocale("en-US"));

describe("Computer kinds and labels", () => {
  it("names all three kinds", () => {
    expect(computerKind({ ...computer, kind: "local" })).toBe("Local Computer");
    expect(computerKind({ ...computer, kind: "hosted" })).toBe("Hosted Computer");
    expect(computerKind(sshComputer)).toBe("SSH Computer");
  });

  it("names an SSH Computer by its endpoint and connection state", () => {
    expect(computerLabel(sshComputer)).toBe(
      "SSH Computer Workstation · ada@build.example.com:2222 · Read-write · /srv/app · Ready",
    );
    expect(computerLabel({ ...sshComputer, ssh_status: "connected" })).toContain("Connected");
    const failed = computerLabel({
      ...sshComputer,
      online: false,
      ssh_status: { unreachable: "connection refused" },
    });
    expect(failed).toContain("Unreachable");
    expect(failed).not.toContain("Offline");
  });

  it("keeps the identifier when a non-owner cannot see the SSH settings", () => {
    expect(computerLabel({ ...sshComputer, ssh: null })).toBe("SSH Computer s1 · /srv/app · Ready");
  });

  it("reads the SSH state with the Space's reason", () => {
    expect(sshState(sshComputer)).toBe("Ready");
    expect(sshState({ ...sshComputer, kind: "local" })).toBeNull();
    expect(
      sshStateWithReason({
        ...sshComputer,
        online: false,
        ssh_status: { unreachable: "connection refused" },
      }),
    ).toBe("Unreachable · connection refused");
    expect(sshStateWithReason({ ...sshComputer, ssh_status: "connected" })).toBe("Connected");
  });
});

describe("Local Computer control", () => {
  it("lets a remote owner control a capable daemon", () => {
    expect(localComputerCanControl(computer, bot, accountId, null)).toBe(true);
    expect(computerCanControl(computer, bot, accountId, null)).toBe(true);
  });

  it("keeps the Hosted watch-and-control surface unchanged", () => {
    expect(computerCanControl({ ...computer, kind: "hosted" }, null, accountId, null)).toBe(true);
    expect(
      computerCanControl({ ...computer, kind: "hosted", screen: false }, null, accountId, null),
    ).toBe(false);
  });

  it("keeps same-machine, unknown, older, and unowned Computers read-only", () => {
    expect(localComputerCanControl(computer, bot, accountId, computer.id)).toBe(false);
    expect(localComputerCanControl(computer, bot, accountId, undefined)).toBe(false);
    expect(
      localComputerCanControl({ ...computer, supports_local_control: false }, bot, accountId, null),
    ).toBe(false);
    expect(
      localComputerCanControl(
        { ...computer, supports_local_control: undefined },
        bot,
        accountId,
        null,
      ),
    ).toBe(false);
    expect(localComputerCanControl({ ...computer, owner: "u2" }, bot, accountId, null)).toBe(false);
    expect(localComputerCanControl(computer, { ...bot, owner: "u2" }, accountId, null)).toBe(false);
    expect(localComputerCanControl({ ...computer, online: false }, bot, accountId, null)).toBe(
      false,
    );
    expect(localComputerCanControl({ ...computer, screen: false }, bot, accountId, null)).toBe(
      false,
    );
    expect(
      localComputerCanControl({ ...computer, supports_local_viewing: false }, bot, accountId, null),
    ).toBe(false);
  });
});
