// Test-harness controls shared by one fake Space instance's state and command
// handlers: gates that hold one answer open, the Bots created through commands,
// and the active command transport.

import type { Bot, EventKind } from "@/shared/api";

// One event a stopped Run's end transaction writes: the interrupted actions'
// ends, then the Run's own.
export interface StopEndEvent {
  kind: EventKind;
  data: Record<string, unknown>;
}

// A send or a decision can be held open, so a test can act while the Space has
// not answered yet.
export interface FakeGates {
  sendGate: Promise<void> | null;
  sendAckGate: Promise<void> | null;
  openSendAck: (() => void) | null;
  // A send whose answer is lost: the Message is recorded, as a Space that took
  // it and never answered records it.
  sendAckLost: unknown;
  openSend: (() => void) | null;
  // A create can be held open, so a test can act while the Space has not
  // answered it yet.
  createGate: Promise<void> | null;
  openCreate: (() => void) | null;
  decideGate: Promise<void> | null;
  openDecide: (() => void) | null;
  approvalGate: Promise<void> | null;
  openApproval: (() => void) | null;
  questionGate: Promise<void> | null;
  openQuestion: (() => void) | null;
  // A rule read for one Bot can be held open, so a test can move to another
  // page while the answer the first page asked for is still in flight.
  ruleGate: { bot: string; gate: Promise<void>; open: () => void } | null;
  // Memory reads can be held open, so a test can answer two reads in the order
  // it chooses.
  holdingMemories: boolean;
  // One Bot's details read can be held open, so a test can see the panel before
  // the Space answers it.
  botShowGate: Promise<void> | null;
  openBotShow: (() => void) | null;
  botShowSnapshot: boolean;
  listGate: Promise<void> | null;
  openList: (() => void) | null;
  // One package's own page can be held open, so a test can leave the view while
  // the answer its read asked for is still in flight.
  detailGate: Promise<void> | null;
  openDetail: (() => void) | null;
  // One browse entry's preview can be held open, so a test can leave the tab or
  // the view while the answer its read asked for is still in flight.
  previewGate: Promise<void> | null;
  openPreview: (() => void) | null;
  // The browse read can be held open, so a test can switch tabs while the
  // indexes are still being read.
  browseGate: Promise<void> | null;
  openBrowse: (() => void) | null;
  // A stopped Run's end events can be held back, so a test can read the page
  // between the Stop answer and the record's events.
  holdStopEvent: boolean;
  heldStopEnds: StopEndEvent[];
}

export interface FakeBotCounts {
  created: number;
  initial: number;
}

export interface FakeHarness {
  gates: FakeGates;
  // The Bots a test created, which bot_list and bot_show answer like the Space's.
  botRegistry: Record<string, Bot>;
  botCounts: FakeBotCounts;
  // The last FakeCommands instance a constructor created for this Space, which
  // reset clears so a test's ephemeral command surface does not outlive its case.
  currentCommands: { current: unknown };
}

export function createGates(): FakeGates {
  return {
    sendGate: null,
    sendAckGate: null,
    openSendAck: null,
    sendAckLost: null,
    openSend: null,
    createGate: null,
    openCreate: null,
    decideGate: null,
    openDecide: null,
    approvalGate: null,
    openApproval: null,
    questionGate: null,
    openQuestion: null,
    ruleGate: null,
    holdingMemories: false,
    botShowGate: null,
    openBotShow: null,
    botShowSnapshot: false,
    listGate: null,
    openList: null,
    detailGate: null,
    openDetail: null,
    previewGate: null,
    openPreview: null,
    browseGate: null,
    openBrowse: null,
    holdStopEvent: false,
    heldStopEnds: [],
  };
}

export function resetGates(gates: FakeGates): void {
  gates.openBotShow?.();
  Object.assign(gates, createGates());
}

export function createHarness(): FakeHarness {
  return {
    gates: createGates(),
    botRegistry: {},
    botCounts: { created: 0, initial: 0 },
    currentCommands: { current: null },
  };
}

export function resetBotRegistry(harness: Pick<FakeHarness, "botRegistry" | "botCounts">): void {
  for (const key of Object.keys(harness.botRegistry)) delete harness.botRegistry[key];
  harness.botCounts.created = 0;
  harness.botCounts.initial = 0;
}
