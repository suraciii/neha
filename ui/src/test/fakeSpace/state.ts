// The fake Space's state factory and default singleton shim: fixtures, every
// domain state slice, the reset that puts a test back on known defaults, and
// the helper methods tests call to hold or release the Space's answers.
import type {
  Card,
  EventKind,
  Message,
  PageCardReference,
  PageView,
  RecordEvent,
  ResolvedEntity,
  SubscriptionHandlers,
} from "@/shared/api";
import { automationState, resetAutomations } from "./automations";
import { boardState, resetBoardTask } from "./boards";
import { botsState, resetBots } from "./bots";
import { botTemplatesState, resetBotTemplates } from "./botTemplates";
import { chatsState, resetChats } from "./chats";
import { computersState, resetComputers } from "./computers";
import {
  accountOf,
  appCard,
  appFile,
  appHtml,
  defaultBot,
  defaultChat,
  defaultComputer,
  defaultHostedComputer,
  defaultOtherBot,
  defaultOtherChat,
  defaultOtherComputer,
  defaultSharedBot,
  defaultThirdBot,
  defaultThirdChat,
  pageOf,
} from "./fixtures";
import { groupState, resetGroups } from "./groups";
import { createHarness, type FakeHarness, resetBotRegistry, resetGates } from "./harness";
import { botFor, copyPage, type Emit } from "./helpers";
import { messagesState, resetMessages } from "./messages";
import { pagesState, resetPages } from "./pages";
import { pluginsState, resetPlugins } from "./plugins";
import { preferencesState, resetPreferences } from "./preferences";
import { refuseCommand } from "./protocol";
import { providerState, resetProviders } from "./providers";
import { resetRules, rulesState } from "./rules";
import { resetRuns, runsState } from "./runs";
import { createVaultDomain, emptyVaultState, resetVault, type VaultDomain } from "./vault";
import { resetWorkspace, workspaceState } from "./workspace";

function createFakeSpaceState(
  harness: FakeHarness,
  getEmit: () => Emit,
  getVault: () => VaultDomain,
) {
  const { gates } = harness;
  const account = accountOf();
  const bot = defaultBot();
  const otherBot = defaultOtherBot();
  const thirdBot = defaultThirdBot();
  const sharedBot = defaultSharedBot();
  const computer = defaultComputer();
  const otherComputer = defaultOtherComputer();
  const hostedComputer = defaultHostedComputer();
  const chat = defaultChat();
  const otherChat = defaultOtherChat();
  const thirdChat = defaultThirdChat();

  const space = {
    ...groupState(),
    ...boardState(),
    ...providerState(),
    ...automationState(),
    ...emptyVaultState(),
    ...computersState([computer, otherComputer, hostedComputer]),
    ...botsState(),
    ...botTemplatesState(),
    ...chatsState(chat),
    ...pagesState(),
    ...messagesState(),
    ...runsState(),
    ...rulesState(),
    ...pluginsState(),
    ...workspaceState(),
    ...preferencesState(),
    // Entity links resolve through `entity_resolve`; a test names the entities
    // it wants the fake Space to know, keyed by `<kind>:<id>`.
    resolvedEntities: {} as Record<string, ResolvedEntity>,
    account,
    bot,
    otherBot,
    thirdBot,
    sharedBot,
    computer,
    otherComputer,
    hostedComputer,
    chat,
    otherChat,
    thirdChat,
    asked: [] as string[],
    // Every command the client sent, with its arguments as they arrived: a test
    // reads the boundary rather than what a case chose to keep, so an argument
    // the client should not have sent shows up.
    frames: [] as { name: string; args?: unknown }[],
    sent: [] as unknown[],
    // The timeout each command reached the fake Space with, so a test can see a
    // command that names its own wait.
    timeouts: {} as Record<string, number | undefined>,
    handlers: null as SubscriptionHandlers | null,
    // A test that needs a snapshot to arrive after subscribe resolves (for
    // example a saved-cursor resumed first frame) defers the fake's opening
    // snapshot and sends it explicitly through `handlers`.
    deferSubscribeSnapshot: false,
    // The gates a test holds one command behind, by name, until it releases them.
    holds: {} as Record<string, Promise<void>[]>,
    // Gates that hold an evaluated answer before delivery, so a test can make
    // the Space compute an older count and then deliver it after a newer fact.
    resultHolds: {} as Record<string, Promise<void>[]>,
    // A command the Space refuses, with the error it answers. A test sets one to
    // see what the page does when the Space says no.
    refuse: {} as Record<string, unknown>,
    // The client build the Space serves in its hello; null answers no release.
    helloRelease: null as string | null,
    // When set, the page's protocol is refused and every command fails with it.
    outdatedRelease: null as string | null,
    // Whether the Space advertises the multi-File Message capability.
    messageFilesSupported: true,
    // An older Space's attention_list omits raw item kind metadata and the
    // modern waiting_requests/summons/task_requests fields.
    legacyAttention: false,
    // Whether the Space advertises `feature_flags` in its hello capabilities.
    featureFlagsSupported: true,
    // Whether the Space advertises `labs` in its hello capabilities (protocol 44+).
    labsSupported: true,
    // Whether the Space accepts edited outgoing draft values (protocol 43).
    outgoingDraftEditsSupported: true,
    // Whether the Space advertises persisted read watermarks (`read_state_v1`).
    readStateSupported: true,
    // Persisted read watermarks held by the fake Space (`conv` or `conv/thread`).
    readBaselineSeq: "0",
    readWatermarks: {} as Record<string, { read_seq: string; manual_unread: boolean }>,
    readMarks: [] as { conversation: string; thread?: string; seq: string }[],
    readUnreadToggles: [] as { conversation: string; thread?: string; unread: boolean }[],
    seq: 100,
    reset(): void {
      resetPreferences(space);
      space.helloRelease = null;
      space.outdatedRelease = null;
      space.messageFilesSupported = true;
      space.legacyAttention = false;
      space.featureFlagsSupported = true;
      space.labsSupported = true;
      space.outgoingDraftEditsSupported = true;
      space.readStateSupported = true;
      space.readBaselineSeq = "0";
      space.readWatermarks = {};
      space.readMarks = [];
      space.readUnreadToggles = [];
      space.releaseSends();
      space.releaseCreates();
      space.releaseDecide();
      getVault().reset();
      space.releaseApprovals();
      space.releaseQuestions();
      space.releaseLists();
      space.releaseDetails();
      space.releasePreview();
      space.releaseBrowse();
      space.releaseMemories();
      resetComputers(space);
      resetBots(space);
      resetBotTemplates(space);
      space.asked = [];
      space.frames = [];
      space.sent = [];
      space.timeouts = {};
      space.holds = {};
      space.resultHolds = {};
      resetPages(space);
      resetChats(space);
      resetBoardTask(space);
      resetGroups(space);
      resetPlugins(space);
      space.handlers = null;
      space.deferSubscribeSnapshot = false;
      resetRuns(space);
      resetMessages(space);
      resetVault(space);
      resetProviders(space);
      resetRules(space);
      resetAutomations(space);
      resetBotRegistry(harness);
      resetWorkspace(space);
      space.resolvedEntities = {};
      space.refuse = {};
      space.seq = 100;
      harness.currentCommands.current = null;
      resetGates(gates);
    },
    // Holds a recorded Message's acknowledgement open, after its Run exists.
    holdSendAck(): void {
      gates.sendAckGate = new Promise<void>((resolve) => {
        gates.openSendAck = resolve;
      });
    },
    releaseSendAck(): void {
      gates.openSendAck?.();
      gates.openSendAck = null;
      gates.sendAckGate = null;
    },
    holdSends(): void {
      gates.sendGate = new Promise<void>((resolve) => {
        gates.openSend = resolve;
      });
    },
    releaseSends(): void {
      gates.openSend?.();
      gates.openSend = null;
      gates.sendGate = null;
    },
    // Holds the end event of a stopped Run, so the Stop answer can be read before
    // the record's event lands.
    holdStopEvents(): void {
      gates.holdStopEvent = true;
    },
    // Emits the end events the held Stop answers deferred.
    releaseStopEvents(): void {
      gates.holdStopEvent = false;
      const emit = getEmit();
      for (const event of gates.heldStopEnds.splice(0)) emit(event.kind, event.data);
    },
    // Makes the next `message_send` record its Message and lose the answer given,
    // as a Space that took the Message and never answered does.
    loseSendAnswer(error: unknown): void {
      gates.sendAckLost = error;
    },
    // Holds one Bot's details read open, so a test can see the panel before the
    // Space has answered it.
    holdBotShow(snapshot = false): void {
      gates.botShowSnapshot = snapshot;
      gates.botShowGate = new Promise<void>((resolve) => {
        gates.openBotShow = resolve;
      });
    },
    releaseBotShow(): void {
      gates.openBotShow?.();
      gates.openBotShow = null;
      gates.botShowGate = null;
      gates.botShowSnapshot = false;
    },
    // Holds a create open, so a test can act while the Space has not answered it.
    holdCreates(): void {
      gates.createGate = new Promise<void>((resolve) => {
        gates.openCreate = resolve;
      });
    },
    releaseCreates(): void {
      gates.openCreate?.();
      gates.openCreate = null;
      gates.createGate = null;
    },
    // Holds one Bot's rule reads open, so a test can act while that Bot's page
    // is still waiting on the rules its own write asked to read again.
    holdRules(targetBot: string): void {
      let open!: () => void;
      const gate = new Promise<void>((resolve) => {
        open = resolve;
      });
      gates.ruleGate = { bot: targetBot, gate, open };
    },
    // Lets the held rule reads answer.
    releaseRules(): void {
      gates.ruleGate?.open();
      gates.ruleGate = null;
    },
    // Holds every memory read open, so a test can answer the reads in the order it
    // chooses rather than the order the page asked for them.
    holdMemories(): void {
      gates.holdingMemories = true;
      space.memoryHolds = [];
    },
    // Holds the next answer of one command until the test calls the returned
    // release, so a slow read can land after the User has already acted.
    holdCommand(name: string): () => void {
      let release = () => {};
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      space.holds[name] = [...(space.holds[name] ?? []), gate];
      return release;
    },
    // Holds the next evaluated answer of one command until the test releases
    // it, so the Space has already computed it from the older state.
    holdCommandResult(
      name:
        | "attention_list"
        | "digest_snapshot"
        | "question_decide"
        | "summon_dismiss"
        | "vault_submit"
        | "vault_submit_scoped"
        | "vault_decline",
    ): () => void {
      let release = () => {};
      const gate = new Promise<void>((resolve) => {
        release = resolve;
      });
      space.resultHolds[name] = [...(space.resultHolds[name] ?? []), gate];
      return release;
    },
    // Lets the held memory read at `which` answer, counted from the oldest.
    releaseMemoryRead(which = 0): void {
      const [held] = space.memoryHolds.splice(which, 1);
      held?.release();
    },
    // Lets every held memory read answer, oldest first.
    releaseMemories(): void {
      gates.holdingMemories = false;
      const held = space.memoryHolds.splice(0);
      for (const hold of held) hold.release();
    },
    // An approval read can be held open, so a test can answer while the Space's
    // word about the record is still in flight.
    holdApprovals(): void {
      gates.approvalGate = new Promise<void>((resolve) => {
        gates.openApproval = resolve;
      });
    },
    releaseApprovals(): void {
      gates.openApproval?.();
      gates.openApproval = null;
      gates.approvalGate = null;
    },
    holdQuestions(): void {
      gates.questionGate = new Promise<void>((resolve) => {
        gates.openQuestion = resolve;
      });
    },
    releaseQuestions(): void {
      gates.openQuestion?.();
      gates.openQuestion = null;
      gates.questionGate = null;
    },
    holdDecide(): void {
      gates.decideGate = new Promise<void>((resolve) => {
        gates.openDecide = resolve;
      });
    },
    releaseDecide(): void {
      gates.openDecide?.();
      gates.openDecide = null;
      gates.decideGate = null;
    },
    holdVaultList(): void {
      getVault().holdVaultList();
    },
    releaseVaultList(): void {
      getVault().releaseVaultList();
    },
    useVault(entry: string, targetBot: string, at = "2026-01-01T00:00:00.000Z"): void {
      getVault().useVault(entry, targetBot, at);
    },
    holdVault(): void {
      getVault().holdVault();
    },
    releaseVault(): void {
      getVault().releaseVault();
    },
    // A library read can be held open, so a test can see the view while its
    // first list is still in flight.
    holdLists(): void {
      gates.listGate = new Promise<void>((resolve) => {
        gates.openList = resolve;
      });
    },
    releaseLists(): void {
      gates.openList?.();
      gates.openList = null;
      gates.listGate = null;
    },
    // A package's own page can be held open, so a test can leave the view while
    // the answer its read asked for is still in flight.
    holdDetails(): void {
      gates.detailGate = new Promise<void>((resolve) => {
        gates.openDetail = resolve;
      });
    },
    releaseDetails(): void {
      gates.openDetail?.();
      gates.openDetail = null;
      gates.detailGate = null;
    },
    // The browse read can be held open, so a test can switch tabs while the
    // indexes are still being read.
    holdBrowse(): void {
      gates.browseGate = new Promise<void>((resolve) => {
        gates.openBrowse = resolve;
      });
    },
    releaseBrowse(): void {
      gates.openBrowse?.();
      gates.openBrowse = null;
      gates.browseGate = null;
    },
    // A browse entry's preview can be held open, so a test can leave the tab or
    // the view while the answer its read asked for is still in flight.
    holdPreview(): void {
      gates.previewGate = new Promise<void>((resolve) => {
        gates.openPreview = resolve;
      });
    },
    releasePreview(): void {
      gates.openPreview?.();
      gates.openPreview = null;
      gates.previewGate = null;
    },
    holdRunShow(run: string): void {
      let release!: () => void;
      let fail!: () => void;
      const gate = new Promise<void>((resolve, reject) => {
        release = resolve;
        fail = () => reject(new Error("the run_show answer was lost"));
      });
      space.runHolds[run] = { gate, release, fail };
    },
    // Lets every read held about one Run answer, after the page moved on.
    releaseRunShow(run: string): void {
      space.runHolds[run]?.release();
      space.runHolds[run] = undefined;
    },
    // A page that reconnects reads a snapshot of the events it missed, and the
    // Space says the cursor it now holds. This is what a real reconnect delivers.
    resume(events: RecordEvent[]): void {
      space.seq += 1;
      space.handlers?.onSnapshot?.(events, `s${space.seq}`, true);
    },
    // The Space removed one installed package: its servers and its skills leave
    // the lists, and the record tells every signed-in account with only the
    // package's id. A member sees the rows leave the lists it holds, without
    // ever reading the package list the Admin alone may see.
    removePackage(plugin: string): void {
      const removed = space.packages.find((pkg) => pkg.plugin === plugin);
      space.packages = space.packages.filter((pkg) => pkg.plugin !== plugin);
      space.servers = space.servers.filter((server) => server.plugin !== plugin);
      space.skills = space.skills.filter((skill) => skill.plugin !== plugin);
      for (const known of [space.bot, space.otherBot, space.thirdBot, space.sharedBot]) {
        known.mcps = (known.mcps ?? []).filter(
          (server) => !removed?.servers.some((entry) => entry.server === server),
        );
        known.skills = (known.skills ?? []).filter(
          (skill) => !removed?.skills.some((entry) => entry.skill === skill),
        );
      }
      getEmit()("neha.plugin.removed", { plugin });
    },
    // A Bot Message that carries an app Card, as the Space records a tool's
    // result. The Card's HTML becomes the File's bytes, and the Message joins the
    // Chat's record, so chat_read answers with the Card.
    showAppCard(card: Card = appCard, html = appHtml): Message {
      const file = card.file ?? null;
      if (file !== null) {
        space.files = [
          ...space.files.filter((known) => known.id !== file),
          { ...appFile, id: file, size: html.length },
        ];
        space.fileContents = { ...space.fileContents, [file]: html };
      }
      const message: Message = {
        id: `card${space.messages.length + 1}`,
        chat: space.chat.id,
        author: { kind: "bot", id: space.bot.id },
        acting: "u1",
        text: "Here is the result.",
        at: "2026-01-01T00:00:01.000Z",
        seq: String(space.messages.length + 2),
        run: null,
        file: null,
        card,
      };
      space.messages = [...space.messages, message];
      return message;
    },
    // A Bot Message that carries a Page Card, as the Space records a Bot's first
    // Page save. The Page joins the Space's own state, so `page_show` answers the
    // metadata the Card asks for; the Message joins the Chat's record, so
    // `chat_read` answers with the Card.
    showPageCard(reference: PageCardReference, page: PageView | null = null): Message {
      const shown = page ?? pageOf({ id: reference.page, current_version: reference.version });
      if (!space.pages.some((known) => known.id === shown.id)) {
        space.pages = [...space.pages, copyPage(shown)];
      }
      const message: Message = {
        id: `page${space.messages.length + 1}`,
        chat: space.chat.id,
        author: { kind: "bot", id: space.bot.id },
        acting: "u1",
        text: "",
        at: "2026-01-01T00:00:01.000Z",
        seq: String(space.messages.length + 2),
        run: null,
        file: null,
        card: { kind: "page", input: { page: reference.page, version: reference.version } },
      };
      space.messages = [...space.messages, message];
      return message;
    },
    // A Bot Message that carries a Bot template Card, as the Space records a
    // curated draft or an import prompt. The Card holds only a reference; a test
    // registers the template bytes under the reference's digest when needed.
    showBotTemplateCard(reference: unknown): Message {
      const message: Message = {
        id: `template${space.messages.length + 1}`,
        chat: space.chat.id,
        author: { kind: "bot", id: space.bot.id },
        acting: "u1",
        text: "",
        at: "2026-01-01T00:00:01.000Z",
        seq: String(space.messages.length + 2),
        run: null,
        file: null,
        card: { kind: "bot_template", input: reference },
      };
      space.messages = [...space.messages, message];
      return message;
    },
    // The record compacts a Chat: the Message whose cursor is `upToSeq` carries
    // the boundary mark a read answers with, and the summary stays the Model's,
    // never the stream's. The record keeps every Message.
    compact(upToSeq: string, summary = "Earlier Messages were summarized."): void {
      // One Chat has at most one boundary: the mark and its summary move to the
      // new Message, and every earlier Message stops carrying both.
      space.messages = space.messages.map((message) => {
        const next: Message = { ...message, compacted: false };
        delete next.compacted_summary;
        if (message.seq === upToSeq) {
          next.compacted = true;
          next.compacted_summary = summary;
        }
        return next;
      });
      getEmit()("neha.chat.compacted", {
        chat: space.chat.id,
        bot: space.bot.id,
        up_to_seq: upToSeq,
        summary,
      });
    },
    // Tells the page that the record added a Message, with the Card it carries.
    announceCard(message: Message): void {
      getEmit()("neha.message.added", {
        chat: message.chat,
        message: message.id,
        text: message.text,
        file: message.file,
        run: message.run,
        ...(message.card ? { card: message.card } : {}),
      });
    },
  };

  return space;
}

export type FakeSpace = ReturnType<typeof createFakeSpaceState>;

export interface FakeSpaceRuntime {
  space: FakeSpace;
  harness: FakeHarness;
  emit: Emit;
  vault: VaultDomain;
}

const runtimes = new WeakMap<FakeSpace, FakeSpaceRuntime>();

export function runtimeForSpace(target: FakeSpace): FakeSpaceRuntime {
  const runtime = runtimes.get(target);
  if (!runtime) {
    throw new Error("expected a FakeSpace created by createFakeSpace() or the default space");
  }
  return runtime;
}

export function createFakeSpaceRuntime(): FakeSpaceRuntime {
  const harness = createHarness();
  let emitFn!: Emit;
  let vaultDomain!: VaultDomain;
  const targetSpace = createFakeSpaceState(
    harness,
    () => emitFn,
    () => vaultDomain,
  );

  // One event the Space writes to the record, delivered live to the page that
  // follows it. The commands that change the record write their event, so a
  // page hears about its own answer the same way it hears about everyone else's.
  emitFn = (
    kind: EventKind,
    data: Record<string, unknown>,
    at = "2026-01-01T00:00:00.000Z",
  ): void => {
    targetSpace.seq += 1;
    targetSpace.handlers?.onEvent?.({
      seq: String(targetSpace.seq),
      kind,
      version: 1,
      at,
      author: { kind: "user", id: "u1" },
      acting: "u1",
      data,
    } as unknown as RecordEvent);
  };

  vaultDomain = createVaultDomain({
    space: targetSpace,
    botName: (id) => botFor(targetSpace, harness.botRegistry, id).name,
    emit: emitFn,
    refuseCommand,
  });

  const runtime: FakeSpaceRuntime = {
    space: targetSpace,
    harness,
    emit: emitFn,
    vault: vaultDomain,
  };
  runtimes.set(targetSpace, runtime);
  return runtime;
}

// Backwards-compatible default singleton shim for legacy tests that import
// `space`, `emit`, or `vault` directly.
export const defaultRuntime = createFakeSpaceRuntime();
export const space = defaultRuntime.space;
export const emit = defaultRuntime.emit;
export const vault = defaultRuntime.vault;
