// The page's one read-only view of whether it has confirmed it is out of
// touch with the Space: explicitly offline, or online with the command
// connection down for at least the reconnect notice delay. The reconnect
// notice, the chat's working projection, and the foreground calibration share
// this one rule so they never disagree about when the page is uncertain.
import { type Accessor, createSignal } from "solid-js";

// How long the connection may stay down before the page says so and stops
// claiming live work.
export const CONNECTION_NOTICE_DELAY_MS = 3_000;

export interface ConnectionWatch {
  isConnected?(): boolean;
  addConnectionListener?(listener: (connected: boolean) => void): () => void;
}

export interface ConnectionUncertaintyState {
  offline: boolean;
  disconnected: boolean;
}

export interface ConnectionUncertainty {
  /** The device reports no network connection. */
  offline: Accessor<boolean>;
  /** Online but the command connection is down right now. */
  disconnected: Accessor<boolean>;
  /** The connection has been down for at least the notice delay. */
  reconnecting: Accessor<boolean>;
  /** Offline or confirmed disconnected: the page must not claim live work. */
  uncertain: Accessor<boolean>;
  /** Whether the device is offline right now, without tracking a signal. */
  isOffline(): boolean;
  /** Whether the connection is down while online right now, without tracking. */
  isDisconnected(): boolean;
  /** Notified synchronously when offline/disconnected state changes. */
  onChange(listener: (state: ConnectionUncertaintyState) => void): () => void;
  dispose(): void;
}

export function browserOnline(): boolean {
  return typeof navigator === "undefined" || navigator.onLine !== false;
}

export function createConnectionUncertainty(commands: ConnectionWatch): ConnectionUncertainty {
  let offlineValue = !browserOnline();
  let connectedValue = commands.isConnected?.() ?? true;
  const [offline, setOffline] = createSignal(offlineValue, { ownedWrite: true });
  const [connected, setConnected] = createSignal(connectedValue, { ownedWrite: true });
  const [reconnecting, setReconnecting] = createSignal(false, { ownedWrite: true });
  const changeListeners = new Set<(state: ConnectionUncertaintyState) => void>();
  let timer: number | null = null;

  function clearTimer(): void {
    if (timer === null) return;
    window.clearTimeout(timer);
    timer = null;
  }

  function state(): ConnectionUncertaintyState {
    return { offline: offlineValue, disconnected: !offlineValue && !connectedValue };
  }

  function emitChange(): void {
    const current = state();
    for (const listener of [...changeListeners]) listener(current);
  }

  function scheduleReconnectNotice(): void {
    if (offlineValue || connectedValue) {
      clearTimer();
      setReconnecting(false);
      return;
    }
    if (timer !== null) return;
    timer = window.setTimeout(() => {
      timer = null;
      if (offlineValue || connectedValue) return;
      setReconnecting(true);
    }, CONNECTION_NOTICE_DELAY_MS);
  }

  function onOffline(): void {
    if (offlineValue) return;
    offlineValue = true;
    setOffline(true);
    clearTimer();
    setReconnecting(false);
    emitChange();
  }

  function onOnline(): void {
    if (!offlineValue) return;
    offlineValue = false;
    setOffline(false);
    scheduleReconnectNotice();
    emitChange();
  }

  const removeConnectionListener = commands.addConnectionListener?.((next) => {
    if (connectedValue === next) {
      // A repeated disconnect signal still reports that the attempt failed.
      if (!next) emitChange();
      return;
    }
    connectedValue = next;
    setConnected(next);
    if (next) {
      clearTimer();
      setReconnecting(false);
    } else {
      scheduleReconnectNotice();
    }
    emitChange();
  });

  if (typeof window !== "undefined") {
    window.addEventListener("offline", onOffline);
    window.addEventListener("online", onOnline);
  }
  scheduleReconnectNotice();

  return {
    offline,
    disconnected: () => !offline() && !connected(),
    reconnecting,
    uncertain: () => offline() || reconnecting(),
    isOffline: () => offlineValue,
    isDisconnected: () => !offlineValue && !connectedValue,
    onChange: (listener) => {
      changeListeners.add(listener);
      listener(state());
      return () => {
        changeListeners.delete(listener);
      };
    },
    dispose: () => {
      clearTimer();
      changeListeners.clear();
      removeConnectionListener?.();
      if (typeof window !== "undefined") {
        window.removeEventListener("offline", onOffline);
        window.removeEventListener("online", onOnline);
      }
    },
  };
}
