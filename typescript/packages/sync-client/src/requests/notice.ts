import { isString } from '@baukit/type-guards';

type Listener = (sentId?: string) => void;

const localListeners = new Map<string, Set<Listener>>();

/** Tells the other queues of a partition that the stored list changed, and which request the server has done. */
export interface ChangeNotice {
  send(sentId?: string): void;
  close(): void;
}

export function openChangeNotice(name: string, onChange: Listener): ChangeNotice {
  if (typeof BroadcastChannel === 'undefined') return openLocalNotice(name, onChange);
  const channel = new BroadcastChannel(name);
  channel.onmessage = ({ data }: MessageEvent<unknown>) => {
    onChange(isString(data) ? data : undefined);
  };
  return {
    send: (sentId) => {
      channel.postMessage(sentId ?? null);
    },
    close: () => {
      channel.close();
    },
  };
}

function openLocalNotice(name: string, onChange: Listener): ChangeNotice {
  const listeners = localListeners.get(name) ?? new Set<Listener>();
  localListeners.set(name, listeners);
  listeners.add(onChange);
  return {
    send: (sentId) => {
      for (const listener of listeners) if (listener !== onChange) listener(sentId);
    },
    close: () => {
      listeners.delete(onChange);
      if (listeners.size === 0 && localListeners.get(name) === listeners) {
        localListeners.delete(name);
      }
    },
  };
}
