// The Vault's process on one Chat page: the entries and credential requests the
// Space reports, the answers this page sent or heard, and the revision that
// lets an older calibration prune only what did not change since its read.
import type { StoreSetter } from "solid-js";
import type {
  Commands,
  VaultEntry,
  VaultList,
  VaultRequest,
  VaultSubmission,
  VaultSubmitResult,
} from "@/shared/api";
import { messageFor } from "@/shared/lib/errors";
import { isOlderSeq } from "@/shared/lib/primitives";
import type { CredentialSubmission } from "@/shared/lib/vault";
import { isRequestAnswered } from "./credentials";
import { createRefreshDebounce } from "./refreshDebounce";
import type { RuntimeEpochs } from "./runtimeEpochs";
import type { ChatState } from "./store";

export type VaultRefreshResult = "ready" | "error" | "superseded";

export interface VaultRequestEvent {
  seq: string;
  answer?: "saved" | "declined" | "granted";
  grantedEntry?: string;
  expired?: boolean;
}

export interface VaultDeps {
  commands: Commands;
  epochs: RuntimeEpochs;
  chat: ChatState;
  setChatState: StoreSetter<ChatState>;
  updateChat(patch: Partial<ChatState>): void;
  updateShell(patch: { error?: unknown }): void;
  updateSettings(patch: {
    vaultStatus?: "loading" | Exclude<VaultRefreshResult, "superseded">;
  }): void;
  adoptEntries(entries: VaultEntry[]): void;
  chatOf(run: string): string | undefined;
  isSettled(run: string): boolean;
  isFollowing(run: string): boolean;
  holdChatRun(chat: string, run: string, step: "running"): void;
  resumeRun(run: string): void;
}

export interface VaultRuntime {
  readVault(): Promise<VaultList | null>;
  readChatVault(chat: string): Promise<VaultList | null>;
  adoptVault(list: VaultList): void;
  noteVaultRequest(request: VaultRequest): void;
  noteEvent(id: string, event: VaultRequestEvent): void;
  applyRequestEvents(): void;
  pruneCalibrationRequests(waiting: string[], sent?: Map<string, number>): void;
  revisionsSnapshot(): Map<string, number>;
  revisionOf(id: string): number;
  isAnswered(request: string): boolean;
  /** Reads the Vault. A record-driven burst coalesces into one read; a
   * caller that wants the answer now (Settings, an answer's confirmation)
   * leaves `coalesce` unset. */
  refreshVault(options?: { coalesce?: boolean }): Promise<VaultRefreshResult>;
  applyCredentialAnswer(
    request: string,
    answer: "saved" | "declined" | "granted",
    run?: string | null,
    seq?: string,
    grantedEntry?: string | null,
  ): void;
  saveCredential(request: VaultRequest, submission: CredentialSubmission): Promise<string | null>;
  grantCredential(
    request: VaultRequest,
    entry: string,
    persistent: boolean,
  ): Promise<string | null>;
  declineCredential(request: VaultRequest): Promise<string | null>;
  reset(): void;
}

export function createVaultRuntime(deps: VaultDeps): VaultRuntime {
  let vaultRequest = 0;
  let vaultRequestsRevision = 0;
  const vaultRequestRevisions = new Map<string, number>();
  // The credential requests this page watched being answered. A read the Space
  // sent before the answer describes the record as it was then, so an answer
  // that lists one again must not put it back.
  const answeredRequests = new Set<string>();
  // Terminal events can arrive before their Card's list read. Keep the event
  // until the Card appears, then apply it over any older pending projection.
  const requestEvents = new Map<string, VaultRequestEvent>();

  async function readVault(): Promise<VaultList | null> {
    try {
      return await deps.commands.command("vault_list", {});
    } catch {
      return null;
    }
  }

  // Reads one Chat's credential request Cards, answered ones included, so a
  // verdict outlives the visit that gave it. A failed read answers null.
  async function readChatVault(chat: string): Promise<VaultList | null> {
    try {
      return await deps.commands.command("vault_list", { chat });
    } catch {
      return null;
    }
  }

  // Takes the Space's word about the Vault: the entries, and the credential
  // requests that still wait. The read says nothing about a request this page
  // already watched being answered, so that one stays away.
  function adoptVault(list: VaultList): void {
    const waiting = list.requests.filter(
      (request) => !isRequestAnswered(request) && !answeredRequests.has(request.request),
    );
    for (const request of waiting) noteVaultRequest(request);
    deps.adoptEntries(list.entries);
    deps.setChatState((draft) => {
      for (const request of waiting) draft.requests[request.request] = { ...request };
    });
    applyRequestEvents();
  }

  // A newer whole-Vault read may add or reaffirm a request while an older
  // calibration is still on its way. The revision lets that calibration prune
  // only the requests that have not changed since its own read began.
  function noteVaultRequest(request: VaultRequest): void {
    vaultRequestRevisions.set(request.request, ++vaultRequestsRevision);
  }

  function noteEvent(id: string, event: VaultRequestEvent): void {
    requestEvents.set(id, event);
  }

  function applyRequestEvents(): void {
    if (requestEvents.size === 0) return;
    deps.setChatState((draft) => {
      for (const [id, event] of requestEvents) {
        const apply = (card: VaultRequest) => {
          if (isOlderSeq(event.seq, card.seq)) return;
          if (event.answer) {
            card.saved = event.answer === "saved";
            card.declined = event.answer === "declined";
            if (event.grantedEntry) card.granted_entry = event.grantedEntry;
          }
          if (event.expired) card.expired = true;
          card.seq = event.seq;
        };
        for (const card of draft.credentials) if (card.request === id) apply(card);
        const pending = draft.requests[id];
        if (pending) apply(pending);
        delete draft.requests[id];
      }
    });
  }

  function pruneCalibrationRequests(waitingRequests: string[], sent?: Map<string, number>): void {
    const waiting = new Set(waitingRequests);
    deps.setChatState((draft) => {
      for (const [id] of Object.entries(draft.requests)) {
        if (waiting.has(id)) continue;
        if (sent) {
          const revision = sent.get(id);
          if (revision === undefined || (vaultRequestRevisions.get(id) ?? 0) !== revision) {
            continue;
          }
        }
        delete draft.requests[id];
        vaultRequestRevisions.delete(id);
      }
    });
  }

  function revisionsSnapshot(): Map<string, number> {
    return new Map(vaultRequestRevisions);
  }

  function revisionOf(id: string): number {
    return vaultRequestRevisions.get(id) ?? 0;
  }

  function isAnswered(request: string): boolean {
    return answeredRequests.has(request);
  }

  // Reads the Vault again after the record says an entry or a request changed.
  async function readVaultRefresh(): Promise<VaultRefreshResult> {
    const request = ++vaultRequest;
    deps.updateSettings({ vaultStatus: "loading" });
    const list = await readVault();
    if (request !== vaultRequest) return "superseded";
    if (!list) {
      deps.updateSettings({ vaultStatus: "error" });
      return "error";
    }
    adoptVault(list);
    deps.updateSettings({ vaultStatus: "ready" });
    return "ready";
  }

  const coalescedVault = createRefreshDebounce<VaultRefreshResult>(
    readVaultRefresh,
    () => "superseded",
  );

  function refreshVault(options: { coalesce?: boolean } = {}): Promise<VaultRefreshResult> {
    if (options.coalesce === true) return coalescedVault.schedule();
    return readVaultRefresh();
  }

  // Applies an answer this page sent or heard about: the Card keeps the verdict,
  // the request stops waiting, and the Run it held either works again or ends.
  function applyCredentialAnswer(
    request: string,
    answer: "saved" | "declined" | "granted",
    run?: string | null,
    seq?: string,
    grantedEntry?: string | null,
  ): void {
    const known = deps.chat.requests[request];
    answeredRequests.add(request);
    vaultRequestRevisions.delete(request);
    deps.setChatState((draft) => {
      delete draft.requests[request];
      const card = draft.credentials.find((candidate) => candidate.request === request);
      if (!card) return;
      card.saved = answer === "saved";
      card.declined = answer === "declined";
      if (grantedEntry) card.granted_entry = grantedEntry;
      if (seq) card.seq = seq;
    });
    const held = run ?? known?.run ?? null;
    if (!held) return;
    // Only the Run still waiting on this exact request works again: an answer
    // that arrives after the record ended its Run must leave the settled
    // projection alone, and one that arrives after the Run began waiting on a
    // newer request must not overwrite that wait.
    if (deps.isSettled(held)) return;
    if (known === undefined || known.run !== held) return;
    const chat = deps.chatOf(held) ?? known.chat;
    if (deps.chat.runs[chat]?.active[held] !== "waiting") return;
    // The User answered, so the Run works again; the record writes the rest.
    deps.holdChatRun(chat, held, "running");
    if (deps.isFollowing(held)) deps.resumeRun(held);
  }

  // Answers one credential request with the values the User typed. A secret
  // leaves with the command and is never kept on this page.
  async function saveCredential(
    request: VaultRequest,
    submission: CredentialSubmission,
  ): Promise<string | null> {
    if (deps.chat.answering) return null;
    const generation = deps.epochs.run();
    deps.updateChat({ answering: request.request });
    deps.updateShell({ error: null });
    try {
      // A single value saved for good keeps the shape every older Space
      // understands. A schema-shaped field set, a one-off entry, or a reuse
      // grant uses the scoped command.
      const legacy =
        submission.value !== undefined &&
        submission.secrets === undefined &&
        submission.values === undefined &&
        !submission.ephemeral;
      let answer: VaultSubmitResult;
      if (legacy) {
        answer = await deps.commands.command("vault_submit", {
          request: request.request,
          value: submission.value ?? "",
        });
      } else {
        const input: VaultSubmission = {
          request: request.request,
          ephemeral: submission.ephemeral,
        };
        if (submission.value !== undefined) input.value = submission.value;
        if (submission.secrets !== undefined) input.secrets = submission.secrets;
        if (submission.values !== undefined) input.values = submission.values;
        answer = await deps.commands.command("vault_submit_scoped", input);
      }
      if (generation !== deps.epochs.run()) return null;
      if (answer.status === "expired") {
        deps.setChatState((draft) => {
          delete draft.requests[answer.request];
          const card = draft.credentials.find((candidate) => candidate.request === answer.request);
          if (card) card.expired = true;
        });
      } else {
        if (request.replace != null) {
          applyCredentialAnswer(answer.request, "granted", answer.run, undefined, request.replace);
        } else {
          applyCredentialAnswer(answer.request, "saved", answer.run);
        }
        void refreshVault();
      }
      return null;
    } catch (reason) {
      if (generation !== deps.epochs.run()) return null;
      deps.updateShell({ error: reason });
      return messageFor(reason);
    } finally {
      if (generation === deps.epochs.run()) deps.updateChat({ answering: null });
    }
  }

  // Answers one credential request with a saved entry the User chose. A
  // persistent grant also lets the Bot use that entry from now on.
  async function grantCredential(
    request: VaultRequest,
    entry: string,
    persistent: boolean,
  ): Promise<string | null> {
    if (deps.chat.answering) return null;
    const generation = deps.epochs.run();
    deps.updateChat({ answering: request.request });
    deps.updateShell({ error: null });
    try {
      const input: VaultSubmission = {
        request: request.request,
        grant: { entry, persistent },
        ephemeral: false,
      };
      const answer = await deps.commands.command("vault_submit_scoped", input);
      if (generation !== deps.epochs.run()) return null;
      if (answer.status === "expired") {
        deps.setChatState((draft) => {
          delete draft.requests[answer.request];
          const card = draft.credentials.find((candidate) => candidate.request === answer.request);
          if (card) card.expired = true;
        });
      } else {
        applyCredentialAnswer(answer.request, "granted", answer.run, undefined, entry);
        void refreshVault();
      }
      return null;
    } catch (reason) {
      if (generation !== deps.epochs.run()) return null;
      deps.updateShell({ error: reason });
      return messageFor(reason);
    } finally {
      if (generation === deps.epochs.run()) deps.updateChat({ answering: null });
    }
  }

  // Declines one credential request; the Run resumes with the refusal.
  async function declineCredential(request: VaultRequest): Promise<string | null> {
    if (deps.chat.answering) return null;
    const generation = deps.epochs.run();
    deps.updateChat({ answering: request.request });
    deps.updateShell({ error: null });
    try {
      const answer = await deps.commands.command("vault_decline", {
        request: request.request,
      });
      if (generation !== deps.epochs.run()) return null;
      if (answer.status === "expired") {
        deps.setChatState((draft) => {
          delete draft.requests[answer.request];
          const card = draft.credentials.find((candidate) => candidate.request === answer.request);
          if (card) card.expired = true;
        });
      } else applyCredentialAnswer(answer.request, "declined", answer.run);
      return null;
    } catch (reason) {
      if (generation !== deps.epochs.run()) return null;
      deps.updateShell({ error: reason });
      return messageFor(reason);
    } finally {
      if (generation === deps.epochs.run()) deps.updateChat({ answering: null });
    }
  }

  return {
    readVault,
    readChatVault,
    adoptVault,
    noteVaultRequest,
    noteEvent,
    applyRequestEvents,
    pruneCalibrationRequests,
    revisionsSnapshot,
    revisionOf,
    isAnswered,
    refreshVault,
    applyCredentialAnswer,
    saveCredential,
    grantCredential,
    declineCredential,
    reset: () => {
      vaultRequest += 1;
      vaultRequestRevisions.clear();
      vaultRequestsRevision = 0;
      coalescedVault.reset();
    },
  };
}
