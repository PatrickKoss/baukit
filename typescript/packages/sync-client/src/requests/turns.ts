import { StorageError } from '@baukit/data-contracts';

import { takeTurn } from './turn.js';

/** Everything of one queue that needs the turn of its partition. */
export class QueueTurns {
  private readonly closing = new AbortController();
  private readonly running = new Set<Promise<unknown>>();

  constructor(private readonly name: string) {}

  get isClosed(): boolean {
    return this.closing.signal.aborted;
  }

  requireOpen(): void {
    if (this.isClosed) throw new StorageError('storage_closed', 'The request queue is closed.');
  }

  /** `run` ends the wait for the turn and the work, `wait` only the wait. */
  async take<Result>(
    work: (signal: AbortSignal) => Promise<Result>,
    { run, wait }: { readonly run?: AbortSignal | undefined; readonly wait?: AbortSignal } = {},
  ): Promise<Result> {
    this.requireOpen();
    const running = withSignals([this.closing.signal, run], (stopping) =>
      withSignals([stopping, wait], (waiting) =>
        takeTurn(this.name, waiting, () => work(stopping)),
      ),
    );
    this.running.add(running);
    try {
      return await running;
    } finally {
      this.running.delete(running);
    }
  }

  async close(): Promise<void> {
    this.closing.abort();
    await Promise.allSettled(this.running);
  }
}

async function withSignals<Result>(
  signals: readonly (AbortSignal | undefined)[],
  work: (signal: AbortSignal) => Promise<Result>,
): Promise<Result> {
  const stopping = new AbortController();
  const stop = () => {
    stopping.abort();
  };
  for (const signal of signals) {
    if (signal?.aborted === true) stop();
    signal?.addEventListener('abort', stop);
  }
  try {
    return await work(stopping.signal);
  } finally {
    for (const signal of signals) signal?.removeEventListener('abort', stop);
  }
}
