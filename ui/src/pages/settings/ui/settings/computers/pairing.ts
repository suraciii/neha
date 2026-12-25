// The shell's pairing state for this machine: which listed Local Computer is
// this browser's own, whether the daemon reports it online, and the Connect
// action that pairs a Local Space or a Hosted one.
import { createEffect, createMemo, createSignal } from "solid-js";
import type { Computer } from "@/shared/api";
import { localSpacePage, spacePageBridge } from "@/shared/desktop";
import { isCurrentComputer } from "@/shared/lib/computers";
import type { ComputersSectionProps } from "./types";

export type ThisComputer = ReturnType<typeof createThisComputer>;

export function createThisComputer(props: ComputersSectionProps) {
  const [connecting, setConnecting] = createSignal(false);
  // The shell's terminal answer for this machine, only after every part of the
  // pairing transaction succeeded. A saved pairing record is not connectivity.
  const [connected, setConnected] = createSignal(false);
  // The Computer id the shell says belongs to this machine. Comparing ids is
  // the only safe merge: a name, list position, or online flag proves nothing.
  const [pairedId, setPairedId] = createSignal<string | null>(null);
  // The shell's answer to "which Computer is this machine" has arrived. Only a
  // settled answer may drive a decision that must not be made twice, such as
  // opening this machine instead of the add flow: the id arrives after mount,
  // so an unsettled read would look like "this machine is not listed".
  const [idSettled, setIdSettled] = createSignal(false);
  // A pairing record exists for this machine, so the shell reconnects on its
  // own and the first-time Connect action stays hidden.
  const [pairedHere, setPairedHere] = createSignal(false);
  const [connectFailed, setConnectFailed] = createSignal(false);
  const bridge = () => spacePageBridge();
  // The shell action that pairs this machine: a Local Space retries its own
  // Local Computer, a Hosted Space pairs a one-use code. A browser has neither.
  const pairingBridge = () => {
    const current = bridge();
    if (!current) return null;
    if (localSpacePage()) return current.retryLocalComputer ? current : null;
    return current.pairLocalComputer ? current : null;
  };
  // The record the shell's pairing names. It may have been unpaired from
  // another device, in which case the list hides it but the shell still knows
  // its old id; keep both facts apart.
  const thisComputerRecord = createMemo(() => {
    const id = pairedId();
    const byId =
      id === null
        ? null
        : (props.computers.find((computer) => computer.kind === "local" && computer.id === id) ??
          null);
    if (byId !== null) return byId;
    if (!localSpacePage()) return null;
    // The shell id arrives after the first pairing; the Local Space's own
    // record is this machine even while it is still unpaired.
    return (
      props.computers.find((computer) => computer.kind === "local" && computer.space === true) ??
      null
    );
  });
  // Only a current record merges with this machine. A `paired:false` record is
  // history: its id must not keep the first-time setup row away, and it is not
  // a target for a new grant.
  const thisComputer = createMemo(() => {
    const known = thisComputerRecord();
    if (known === null) return null;
    // A Local Space's own record is this machine even before pairing; a local
    // record for a Hosted Space still needs the current-pairing check.
    if (localSpacePage() && known.kind === "local" && known.space === true) return known;
    // The shell may still name an older, withdrawn record after this machine
    // was re-recorded. The Local Space's own record is the current one.
    if (localSpacePage() && known.kind === "local" && !isCurrentComputer(known)) {
      return (
        props.computers.find((computer) => computer.kind === "local" && computer.space === true) ??
        null
      );
    }
    return isCurrentComputer(known) ? known : null;
  });
  const locallyUnpaired = () => thisComputerRecord()?.paired === false;
  // The shell's last success is not the Space's truth after another device
  // unpairs this computer. The explicit false wins until a real re-pair makes
  // a current record again.
  const connectedHere = () => (locallyUnpaired() ? false : connected());
  const pairedHereNow = () => (locallyUnpaired() ? false : pairedHere());
  const isThisComputer = (computer: Computer) =>
    computer.kind === "local" && thisComputer()?.id === computer.id;
  // The Local Space's own machine is its execution environment, not a device
  // the User can remove. `space` covers the server's default record; the shell
  // id covers a paired record written before that flag.
  const localSpaceOwn = (computer: Computer) =>
    localSpacePage() &&
    computer.kind === "local" &&
    (computer.space === true || isThisComputer(computer));
  // Once the Space lists the same id, its `online` is the current truth. The
  // shell's one-shot pairing state must not outlive that record: a daemon that
  // went offline after connecting would otherwise read online forever.
  const thisComputerOnline = () => {
    const listed = thisComputer();
    if (listed !== null) return listed.online === true;
    return connectedHere();
  };
  // A record that goes offline also retires the shell's earlier success, so
  // the setup row cannot keep claiming a connection the list now denies.
  createEffect(
    () => thisComputer()?.online,
    (online, previous) => {
      if (online === false && previous === true) setConnected(false);
    },
  );
  // A cross-device unpair arrives as a record, not as a shell event. Retire
  // the shell's old pairing and connection so neither the setup row nor the
  // detail can keep a stale connection or re-pair as if a credential existed.
  createEffect(
    () => locallyUnpaired(),
    (unpaired) => {
      if (!unpaired) return;
      setConnected(false);
      setPairedHere(false);
    },
  );

  // A pairing writes its Computer id only after the shell's transaction. Ask
  // again so the newly listed record merges with this machine immediately
  // instead of waiting for a page reload.
  let idRead = 0;
  // The one authority for "this shell can name this machine": only then can the
  // Space list ever say that this machine is already added. It answers the one
  // callable reader as well, so a caller cannot reach a name it did not ask for.
  const thisComputerIdReader = () => {
    const read = bridge()?.localComputerId;
    return typeof read === "function" ? read : undefined;
  };
  const canNameThisComputer = () => thisComputerIdReader() !== undefined;
  async function readThisComputerId() {
    const read = thisComputerIdReader();
    if (!read) {
      // Nothing will ever answer: a reader without the shell, or a shell too
      // old to name this machine, has no machine of its own to look for.
      setIdSettled(true);
      return;
    }
    const generation = ++idRead;
    try {
      const id = await read(undefined);
      if (generation !== idRead) return;
      const known = typeof id === "string" && id !== "" ? id : null;
      setPairedId(known);
      if (known !== null) {
        const listed = props.computers.find(
          (computer) => computer.kind === "local" && computer.id === known,
        );
        // A remote id from a previous sign-in alone cannot establish that
        // this account paired the machine. Keep a live shell event if the
        // current list has not caught up yet.
        if (listed || localSpacePage()) setPairedHere(listed?.paired !== false);
      }
    } catch {
      // An older shell or a failed read leaves the list under its own names.
    } finally {
      if (generation === idRead) setIdSettled(true);
    }
  }

  // The native menu can start the same pairing while Settings stays open; the
  // app shell approves its code and tells the section to read the list again.
  createEffect(
    () => true,
    () => {
      const refresh = () => {
        void props.onRefresh();
        void readThisComputerId();
      };
      window.addEventListener("neha-computers-changed", refresh);
      return () => window.removeEventListener("neha-computers-changed", refresh);
    },
  );

  // Ask which Computer is this machine. Only an id answer can merge a listed
  // record with this machine; an older shell that cannot answer leaves every
  // Computer under its own name.
  createEffect(
    () => bridge(),
    () => {
      if (!canNameThisComputer()) {
        // Nothing will ever answer, so the question is settled: a reader
        // without the shell has no machine of its own to add.
        setIdSettled(true);
        return;
      }
      void readThisComputerId();
    },
  );

  // A Local Space can report whether this machine's own Computer is paired,
  // online, and why a start failed. A pairing record alone never shows Online.
  createEffect(
    () => bridge(),
    (current) => {
      if (!current || !localSpacePage() || !current.localComputerStatus) return;
      let live = true;
      void current
        .localComputerStatus()
        .then((status) => {
          // A live attempt reports its own outcome; a status read that lands
          // after the User acted must not overwrite it.
          if (!live || connecting()) return;
          setPairedHere(status.paired);
          setConnected(status.paired && status.online);
          if (!status.online && typeof status.message === "string" && status.message !== "") {
            setConnectFailed(true);
          }
        })
        .catch(() => {});
      return () => {
        live = false;
      };
    },
  );

  // Shell persistence and a live connection are different events. A daemon
  // retry belongs to the saved Computer, not a second Add transaction.
  createEffect(
    () => bridge()?.onLocalComputerState,
    (subscribe) => {
      if (!subscribe) return;
      return subscribe((state) => {
        if (state.phase === "paired" || state.phase === "connected") {
          const online = state.phase === "connected";
          setPairedHere(true);
          setConnected(online);
          setConnectFailed(false);
          props.onNote(online ? "settings.computers.connect.done" : "settings.computers.add.done");
          // The Space's own record decides Online from here on; wait for its
          // refreshed answer so the card never claims a connection it cannot
          // see. The pairing id is read again because it now exists.
          void readThisComputerId();
          void (async () => {
            try {
              await props.onRefresh();
            } catch {
              // The read error keeps its own retry; the shell still connected.
            } finally {
              setConnecting(false);
            }
          })();
        } else if (state.phase === "cancelled") {
          // The User stopped the pairing; nothing failed and a retry is
          // available as soon as they ask for one.
          setConnected(false);
          setConnectFailed(false);
          setConnecting(false);
        } else {
          setConnected(false);
          setConnectFailed(true);
          setConnecting(false);
          // The attempt may have written a pairing before the daemon failed;
          // read whether one now exists so the first-time Connect action does
          // not replace the shell's automatic reconnect.
          const read = bridge()?.localComputerStatus;
          if (read && localSpacePage()) {
            void read()
              .then((status) => setPairedHere(status.paired))
              .catch(() => {});
          }
        }
      });
    },
  );

  async function connectThisComputer() {
    const pairing = pairingBridge();
    // The Space's record owns Online once this machine is listed; a stale
    // shell success must not block the Connect the card just offered.
    if (!pairing || connecting() || thisComputerOnline()) return;
    props.onNote(null);
    setConnectFailed(false);
    setConnected(false);
    setConnecting(true);
    try {
      // The Local Space has no pairing code: the shell starts this machine's
      // Local Computer from the page's session and reports the terminal state,
      // so a successful retry is completed by `onLocalComputerState`.
      if (localSpacePage() && pairing.retryLocalComputer) {
        const result = await pairing.retryLocalComputer();
        if (result.cancelled) {
          setConnecting(false);
          return;
        }
        if (!result.ok) {
          setConnectFailed(true);
          setConnecting(false);
        }
        return;
      }
      const pair = pairing.pairLocalComputer;
      if (!pair) {
        setConnecting(false);
        return;
      }
      const result = await pair();
      if (result.cancelled) {
        setConnecting(false);
        return;
      }
      if (!result.ok || typeof result.code !== "string" || result.code === "") {
        setConnectFailed(true);
        setConnecting(false);
        return;
      }
      // Only the shell can confirm that it saved the approved pairing.
      const added = await props.onAdd(result.code);
      if (added === null && !pairedHereNow() && !connectedHere()) {
        setConnectFailed(true);
        setConnecting(false);
      }
    } catch {
      setConnectFailed(true);
      setConnecting(false);
    }
  }

  // Restarts an offline Hosted Space pairing without minting a duplicate
  // Computer record; only falls back to explicit pairing when the shell says no
  // valid pairing exists or its credential was rejected.
  async function reconnectThisComputer(onRePaired?: (id: string) => void) {
    const current = bridge();
    if (!current || connecting() || thisComputerOnline()) return;
    props.onNote(null);
    setConnectFailed(false);
    setConnected(false);
    setConnecting(true);
    try {
      if (current.retryLocalComputer) {
        const result = await current.retryLocalComputer();
        if (result.cancelled) {
          setConnecting(false);
          return;
        }
        if (result.ok) {
          // Daemon restart is running; terminal state arrives on onLocalComputerState.
          return;
        }
        if (!result.needsRePair) {
          setConnectFailed(true);
          setConnecting(false);
          return;
        }
      }
      const pair = current.pairLocalComputer;
      if (!pair) {
        setConnectFailed(true);
        setConnecting(false);
        return;
      }
      const result = await pair();
      if (result.cancelled) {
        setConnecting(false);
        return;
      }
      if (!result.ok || typeof result.code !== "string" || result.code === "") {
        setConnectFailed(true);
        setConnecting(false);
        return;
      }
      const added = await props.onAdd(result.code);
      if (added !== null) {
        onRePaired?.(added);
      } else if (!pairedHereNow() && !connectedHere()) {
        setConnectFailed(true);
        setConnecting(false);
      }
    } catch {
      setConnectFailed(true);
      setConnecting(false);
    }
  }

  return {
    connecting,
    setConnecting,
    connected,
    setConnected,
    pairedId,
    setPairedId,
    idSettled,
    canNameThisComputer,
    pairedHere,
    setPairedHere,
    connectFailed,
    setConnectFailed,
    bridge,
    pairingBridge,
    thisComputerRecord,
    thisComputer,
    locallyUnpaired,
    connectedHere,
    pairedHereNow,
    isThisComputer,
    localSpaceOwn,
    thisComputerOnline,
    connectThisComputer,
    reconnectThisComputer,
  };
}
