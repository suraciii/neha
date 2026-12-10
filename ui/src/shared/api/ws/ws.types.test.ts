// Compile-time fixtures for the command and event surfaces. `tsc --noEmit`
// checks this file with the rest of `src`, so an unused `@ts-expect-error`
// fails the build when a constraint stops rejecting its case; the positive
// `expectTypeOf` assertions fail when a generated shape drifts.

import { describe, expectTypeOf, it } from "vitest";
import type { BotListEntry } from "@/generated/commands";
import type { EventKind, NotificationScope } from "@/generated/record";
import type { MessageView } from "@/generated/state";
import type { FakeCommands } from "@/test/fakeSpace";
import type { CommandResultMap } from "../wire";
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
  void commands.command("chat_read", { bot: "b" });
  // @ts-expect-error an unknown event kind is not a RecordEvent kind
  const unknownKind: EventKind = "neha.not.a.kind";
  void unknownKind;
}
void rejectedCallSites;

// These declarations are never run: `tsc` checks that each one is rejected.
function rejectedResultSites() {
  // @ts-expect-error the result map knows no such command
  type UnknownCommand = CommandResultMap["not_a_command"];
  // @ts-expect-error notification_list answers mutes, not entries
  type WrongField = CommandResultMap["notification_list"]["entries"];
  // @ts-expect-error each command keeps its own answer; the cast cannot mix them
  const mixed = { mutes: [] } as CommandResultMap["preference_list"];
  // @ts-expect-error a list answer is an array, so it has no named field
  const listed = (null as unknown as CommandResultMap["bot_list"]).bots;
  void (null as unknown as UnknownCommand);
  void (null as unknown as WrongField);
  void mixed;
  void listed;
}
void rejectedResultSites;

// The fake test transport must satisfy the same command contract as the real
// connection, with no `as` cast bridging them. This is a type-only check, so
// the fixture never touches a runtime value.
type FakeCommandsContract =
  FakeCommands extends Pick<Commands, "command" | "commandWith" | "subscribe" | "close">
    ? true
    : never;
function fakeContractSites(contract: FakeCommandsContract) {
  void contract;
}
void fakeContractSites;

describe("the generated command surface", () => {
  it("derives each command's arguments from CommandCall", () => {
    expectTypeOf<CommandArgs<"chat_read">>().toEqualTypeOf<{
      chat: string;
      from?: string | null;
    }>();
    expectTypeOf<CommandArgs<"provider_list">>().toEqualTypeOf<undefined>();
    expectTypeOf<CommandArgs<"skill_list">>().toEqualTypeOf<{ bot?: string | null }>();
  });

  it("types every command's answer from the generated result map", () => {
    expectTypeOf<CommandResultMap["bot_list"]>().toEqualTypeOf<BotListEntry[]>();
    expectTypeOf<CommandResultMap["notification_list"]>().toEqualTypeOf<{
      mutes: { scope: NotificationScope; muted: boolean }[];
    }>();
    expectTypeOf<CommandResultMap["chat_read"]>().toEqualTypeOf<MessageView[]>();
  });
});
