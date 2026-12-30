const localListeners = new Map<string, Set<() => void>>();

/** Tells the other queues of a partition that the stored list changed. It says nothing about the content. */
export interface ChangeNotice {
  send(): void;
  close(): void;
}

export function openChangeNotice(name: string, onChange: () => void): ChangeNotice {
  if (typeof BroadcastChannel === 'undefined') return openLocalNotice(name, onChange);
  const channel = new BroadcastChannel(name);
  channel.onmessage = onChange;
  return {
    send: () => {
      channel.postMessage(null);
    },
    close: () => {
      channel.close();
    },
  };
}

function openLocalNotice(name: string, onChange: () => void): ChangeNotice {
  const listeners = localListeners.get(name) ?? new Set();
  localListeners.set(name, listeners);
  listeners.add(onChange);
  return {
    send: () => {
      for (const listener of listeners) if (listener !== onChange) listener();
    },
    close: () => {
      listeners.delete(onChange);
      if (listeners.size === 0 && localListeners.get(name) === listeners) {
        localListeners.delete(name);
      }
    },
  };
}
