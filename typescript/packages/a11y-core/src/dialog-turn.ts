import { useLayoutEffect, useState, useSyncExternalStore } from 'react';
import { Platform } from 'react-native';

type DialogId = symbol;

const BESIDE_ANOTHER =
  'A Dialog opened while another one stays open. Close the open one in the same update, or give ' +
  'the new one `nested` and render it as a direct child of the open one.';
const REMOVED_WHILE_OPEN =
  'A Dialog opened in the update that removed another open one. iOS reports the end of a removed ' +
  'dialog to nobody, so the new one cannot wait for it. Keep the first one mounted and set its ' +
  '`visible` to false.';

/** Who is open and who iOS still takes off the screen. A phone has one such place, so has a module. */
let open: DialogId | undefined;
let shown: DialogId | undefined;
let closing: DialogId | undefined;
let removed: DialogId | undefined;
const listeners = new Set<() => void>();

function changed(): void {
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function take(id: DialogId): void {
  if (open !== undefined && open !== id) throw new Error(BESIDE_ANOTHER);
  if (removed !== undefined && removed !== id) throw new Error(REMOVED_WHILE_OPEN);
  removed = undefined;
  open = id;
  changed();
}

function release(id: DialogId): void {
  if (open !== id) return;
  open = undefined;
  // iOS sends no `onDismiss` for a Modal that it never presented.
  if (Platform.OS === 'ios' && shown === id) closing = id;
  shown = undefined;
  changed();
}

function remove(id: DialogId): void {
  if (closing === id) closing = undefined;
  if (open === id) {
    open = undefined;
    shown = undefined;
    removed = id;
    void Promise.resolve().then(() => {
      if (removed === id) removed = undefined;
    });
  }
  changed();
}

/** What a top-level dialog tells about its `Modal`, and whether that may be on the screen. */
export interface DialogTurn {
  readonly presented: boolean;
  readonly onShow: () => void;
  readonly onDismiss: () => void;
}

/**
 * Lets one dialog at a time onto the screen. React runs the cleanups of an update before its new
 * effects, so a dialog that opens sees the one that closes in the same update.
 */
export function useDialogTurn(visible: boolean): DialogTurn {
  const [id] = useState<DialogId>(() => Symbol('dialog'));
  const hasTurn = (): boolean => open === id && closing === undefined;
  const isMyTurn = useSyncExternalStore(subscribe, hasTurn, hasTurn);

  useLayoutEffect(
    () => () => {
      remove(id);
    },
    [id],
  );
  useLayoutEffect(() => {
    if (!visible) return;
    take(id);
    return () => {
      release(id);
    };
  }, [id, visible]);

  return {
    presented: visible && isMyTurn,
    onShow: () => {
      if (open === id) shown = id;
    },
    onDismiss: () => {
      if (closing !== id) return;
      closing = undefined;
      changed();
    },
  };
}
