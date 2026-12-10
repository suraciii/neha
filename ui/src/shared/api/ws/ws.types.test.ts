// Compile-time fixtures for the command and event surfaces. `tsc --noEmit`
// checks this file with the rest of `src`, so an unused `@ts-expect-error`
// fails the build when a constraint stops rejecting its case; the positive
// `expectTypeOf` assertions fail when a generated shape drifts.

import { describe, expectTypeOf, it } from "vitest";
import type { EventKind } from "@/generated/record";
import type { CommandArgs, Commands } from "./ws";

declare const commands: Commands;

// These calls are never run: `tsc` checks that each one is rejected.
function rejectedCallSites() {
  // @ts-expect-error a Chat command takes a chat, not a bot
  void commands.command("chat_read", { bot: "b" });
  // @ts-expect-error a unit command carries no arguments
  void commands.command("provider_list", {});
  // @ts-expect-error the Space knows no such command
  void commands.command("not_a_command");
  // @ts-expect-error a required field is missing
  void commands.command("bot_show", {});
  // @ts-expect-error even an explicit response type keeps the arguments checked
  void commands.command<{ chat: string }>("chat_read", { bot: "b" });
  // @ts-expect-error an unknown event kind is not a RecordEvent kind
  const unknownKind: EventKind = "neha.not.a.kind";
  void unknownKind;
}
void rejectedCallSites;

describe("the generated command surface", () => {
  it("derives each command's arguments from CommandCall", () => {
    expectTypeOf<CommandArgs<"chat_read">>().toEqualTypeOf<{
      chat: string;
      from?: string | null;
    }>();
    expectTypeOf<CommandArgs<"provider_list">>().toEqualTypeOf<undefined>();
    expectTypeOf<CommandArgs<"skill_list">>().toEqualTypeOf<{ bot?: string | null }>();
  });
});
