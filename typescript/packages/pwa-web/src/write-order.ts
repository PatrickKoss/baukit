/** The turn of one request to write its response to the cache. */
export interface WriteTurn {
  /** Writes unless a later request for the same key wrote before. */
  readonly write: (put: () => Promise<void>) => Promise<void>;
  /** Ends the turn. Call it once, also when the request failed. */
  readonly end: () => void;
}

interface KeyState {
  openTurns: number;
  lastWritten: number;
}

/**
 * Keeps an older response from replacing a newer one in the cache. Requests take turns in the order
 * they start, and it forgets a key when its last turn ends.
 */
export function createWriteOrder(): (key: string) => WriteTurn {
  const keys = new Map<string, KeyState>();
  let started = 0;

  return (key) => {
    started += 1;
    const turn = started;
    const state = keys.get(key) ?? { openTurns: 0, lastWritten: 0 };
    keys.set(key, state);
    state.openTurns += 1;

    return {
      write: async (put) => {
        const { lastWritten } = state;
        if (lastWritten > turn) return;
        state.lastWritten = turn;
        try {
          await put();
        } catch (error) {
          if (state.lastWritten === turn) state.lastWritten = lastWritten;
          throw error;
        }
      },
      end: () => {
        state.openTurns -= 1;
        if (state.openTurns === 0) keys.delete(key);
      },
    };
  };
}
