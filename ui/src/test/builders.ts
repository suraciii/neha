// Authoritative `Partial<T>` domain data builders shared across tests and the
// fake Space harness. Pure record builders live in `./fakeSpace/fixtures` so
// there is one fixture vocabulary across slice tests and App integration tests.
import { type Mock, vi } from "vitest";

import { type Commands, PROTOCOL_VERSION } from "@/shared/api";

export {
  accountOf,
  automationFiringsOf,
  automationsOf,
  boardOf,
  botOf,
  botUsageOf,
  browseView,
  chatOf,
  deploymentConfigOf,
  directoryEntry,
  fileOf,
  hostAccountOf,
  indexEntry,
  indexPreview,
  indexState,
  messageOf,
  modelOf,
  pageOf,
  runListItem,
  runTraceResult,
  urlPluginPreview,
  usageOf,
} from "./fakeSpace/fixtures";

export type CommandHandler = (name: string, args?: unknown) => unknown | Promise<unknown>;

export type CommandsStubOverrides = Partial<
  Omit<Commands, "command"> & {
    command: CommandHandler;
  }
>;

export type CommandsStub = Commands & {
  command: Mock<CommandHandler>;
};

/**
 * Builds a typed `Commands` stub with safe capability defaults and a Vitest
 * `command` spy that fails closed on unexpected commands unless overridden.
 */
export function commandsOf(overrides: CommandHandler | CommandsStubOverrides = {}): CommandsStub {
  const options: CommandsStubOverrides =
    typeof overrides === "function" ? { command: overrides } : overrides;
  const raw =
    options.command ??
    ((name: string) => {
      throw new Error(`unexpected command ${name}`);
    });
  const command: Mock<CommandHandler> = vi.isMockFunction(raw)
    ? (raw as unknown as Mock<CommandHandler>)
    : vi.fn<CommandHandler>(raw);
  return {
    onUnauthorized: null,
    addConnectionListener: vi.fn(() => () => undefined),
    onComputerChanged: null,
    onBackgroundProcessesChanged: null,
    onReadStateChanged: null,
    onOutdated: null,
    supportsAutomations: () => true,
    supportsBackgroundProcesses: () => true,
    supportsChatSuggestions: () => true,
    supportsChatNextPrompt: () => true,
    serverProtocolVersion: () => PROTOCOL_VERSION,
    supportsOutgoingDraftEdits: () => true,
    supportsMessageFiles: () => true,
    supportsFeatureFlags: () => true,
    supportsLabs: () => true,
    supportsVoiceInput: () => false,
    supportsVoiceSpeech: () => false,
    supportsVoiceSession: () => false,
    supportsReadState: () => false,
    supportsDeferredWakes: () => false,
    connectionRevision: () => 0,
    isConnected: () => true,
    close: vi.fn(async () => undefined),
    subscribe: vi.fn(async () => undefined),
    commandWith: (name: string, args?: unknown) => command(name, args),
    ...options,
    command,
  } as unknown as CommandsStub;
}
