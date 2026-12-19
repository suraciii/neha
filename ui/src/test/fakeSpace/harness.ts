// Test-harness controls shared by the fake Space's state and command handlers:
// gates that hold one answer open, and the Bots tests created through commands.

import type { Bot, EventKind } from "@/shared/api";

// One event a stopped Run's end transaction writes: the interrupted actions'
// ends, then the Run's own.
export interface StopEndEvent {
  kind: EventKind;
  data: Record<string, unknown>;
}

// A send or a decision can be held open, so a test can act while the Space has
// not answered yet.
export const gates = {
  sendGate: null as Promise<void> | null,
  sendAckGate: null as Promise<void> | null,
  openSendAck: null as (() => void) | null,
  // A send whose answer is lost: the Message is recorded, as a Space that took
  // it and never answered records it.
  sendAckLost: null as unknown,
  openSend: null as (() => void) | null,
  // A create can be held open, so a test can act while the Space has not
  // answered it yet.
  createGate: null as Promise<void> | null,
  openCreate: null as (() => void) | null,
  decideGate: null as Promise<void> | null,
  openDecide: null as (() => void) | null,
  approvalGate: null as Promise<void> | null,
  openApproval: null as (() => void) | null,
  questionGate: null as Promise<void> | null,
  openQuestion: null as (() => void) | null,
  // A rule read for one Bot can be held open, so a test can move to another
  // page while the answer the first page asked for is still in flight.
  ruleGate: null as { bot: string; gate: Promise<void>; open: () => void } | null,
  // Memory reads can be held open, so a test can answer two reads in the order
  // it chooses.
  holdingMemories: false,
  // One Bot's details read can be held open, so a test can see the panel before
  // the Space answers it.
  botShowGate: null as Promise<void> | null,
  openBotShow: null as (() => void) | null,
  botShowSnapshot: false,
  listGate: null as Promise<void> | null,
  openList: null as (() => void) | null,
  // One package's own page can be held open, so a test can leave the view while
  // the answer its read asked for is still in flight.
  detailGate: null as Promise<void> | null,
  openDetail: null as (() => void) | null,
  // One browse entry's preview can be held open, so a test can leave the tab or
  // the view while the answer its read asked for is still in flight.
  previewGate: null as Promise<void> | null,
  openPreview: null as (() => void) | null,
  // The browse read can be held open, so a test can switch tabs while the
  // indexes are still being read.
  browseGate: null as Promise<void> | null,
  openBrowse: null as (() => void) | null,
  // A stopped Run's end events can be held back, so a test can read the page
  // between the Stop answer and the record's events.
  holdStopEvent: false,
  heldStopEnds: [] as StopEndEvent[],
};

export function resetGates(): void {
  gates.openBotShow?.();
  gates.sendGate = null;
  gates.sendAckGate = null;
  gates.openSendAck = null;
  gates.sendAckLost = null;
  gates.openSend = null;
  gates.createGate = null;
  gates.openCreate = null;
  gates.decideGate = null;
  gates.openDecide = null;
  gates.approvalGate = null;
  gates.openApproval = null;
  gates.questionGate = null;
  gates.openQuestion = null;
  gates.ruleGate = null;
  gates.holdingMemories = false;
  gates.botShowGate = null;
  gates.openBotShow = null;
  gates.botShowSnapshot = false;
  gates.listGate = null;
  gates.openList = null;
  gates.detailGate = null;
  gates.openDetail = null;
  gates.previewGate = null;
  gates.openPreview = null;
  gates.browseGate = null;
  gates.openBrowse = null;
  gates.holdStopEvent = false;
  gates.heldStopEnds = [];
}

// The Bots a test created, which bot_list and bot_show answer like the Space's.
export const botRegistry: Record<string, Bot> = {};
export const botCounts = { created: 0, initial: 0 };

export function resetBotRegistry(): void {
  for (const key of Object.keys(botRegistry)) delete botRegistry[key];
  botCounts.created = 0;
  botCounts.initial = 0;
}

// The last FakeCommands instance a constructor created, which the reset
// clears so a test's ephemeral command surface does not outlive its case.
export const currentCommands: { current: unknown } = { current: null };
