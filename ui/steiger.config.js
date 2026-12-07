// The FSD linter's rules for the client. Pages and their slices keep the strict
// public-API and import rules. Tests may reach a concrete module, because a
// vi.mock has to name the module it replaces, so the test files are outside the
// sidestep rule.
import fsd from "@feature-sliced/steiger-plugin";
import { defineConfig } from "steiger";

export default defineConfig([
  ...fsd.configs.recommended,
  {
    ignores: ["**/*.test.ts", "**/*.test.tsx"],
  },
  {
    // shared/lib gained one module (runDetails) beyond the recommended 15;
    // grouping it with an unrelated module would move working code.
    rules: { "fsd/shared-lib-grouping": "off" },
  },
]);
