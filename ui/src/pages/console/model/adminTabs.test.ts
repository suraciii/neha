import { describe, expect, it } from "vitest";
import { adminTabs } from "./adminTabs";
import type { ConsoleAdminCapabilities } from "./hostTypes";

function capabilities(overrides: Partial<ConsoleAdminCapabilities> = {}): ConsoleAdminCapabilities {
  return {
    accounts: true,
    admission: true,
    account_invitations: true,
    spaces: true,
    models: true,
    plugins: false,
    credits: true,
    hosted_compute: false,
    system: true,
    ...overrides,
  };
}

describe("adminTabs", () => {
  it("shows Plugins only when the deployment offers it", () => {
    expect(adminTabs(capabilities({ plugins: true }))).toEqual([
      "invitations",
      "accounts",
      "spaces",
      "models",
      "plugins",
      "credits",
      "system",
    ]);
    expect(adminTabs(capabilities())).toEqual([
      "invitations",
      "accounts",
      "spaces",
      "models",
      "credits",
      "system",
    ]);
  });
});
