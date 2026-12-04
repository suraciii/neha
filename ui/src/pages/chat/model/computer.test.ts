import { describe, expect, it } from "vitest";

import { space } from "@/test/fakeSpace";
import { localComputerCanControl } from "./computer";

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

describe("Local Computer control", () => {
  it("lets a remote owner control a capable daemon", () => {
    expect(localComputerCanControl(computer, bot, accountId, null)).toBe(true);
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
