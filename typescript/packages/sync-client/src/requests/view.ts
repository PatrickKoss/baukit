import { ignoreFailure } from '@baukit/async';
import { CodedError } from '@baukit/type-guards';

import type { QueuedRequest, RequestQueueSnapshot } from './contracts.js';
import type { AnyBodies } from './list.js';

/** The snapshot of the list and who watches it. */
export class QueueView<Bodies> {
  snapshot: RequestQueueSnapshot<Bodies> = { status: 'loading' };
  private readonly listeners = new Set<() => void>();
  private reading: Promise<void> | undefined;
  private isStale = false;
  private isClosed = false;

  constructor(private readonly requests: () => Promise<QueuedRequest<AnyBodies>[]>) {}

  /** Resolves after a read that began after this call. */
  refresh(): Promise<void> {
    this.isStale = true;
    this.reading ??= this.readWhileStale();
    return this.reading;
  }

  refreshInBackground(): void {
    void ignoreFailure(this.refresh(), 'The snapshot keeps the failure of a read.');
  }

  subscribe(listener: () => void): () => void {
    const own = () => {
      listener();
    };
    this.listeners.add(own);
    return () => {
      this.listeners.delete(own);
    };
  }

  close(): void {
    this.isClosed = true;
    this.listeners.clear();
  }

  private async readWhileStale(): Promise<void> {
    try {
      while (this.isStale) {
        this.isStale = false;
        await this.read();
      }
    } finally {
      this.reading = undefined;
    }
  }

  private async read(): Promise<void> {
    let next: RequestQueueSnapshot<Bodies>;
    try {
      const requests = (await this.requests()) as QueuedRequest<Bodies>[];
      next = { status: 'ready', requests };
    } catch (cause) {
      if (this.snapshot.status === 'ready' && !isUnreadable(cause)) return;
      next = { status: 'unreadable', cause };
    }
    if (this.isClosed) return;
    this.snapshot = next;
    for (const listener of this.listeners) listener();
  }
}

function isUnreadable(cause: unknown): boolean {
  return cause instanceof CodedError && cause.code === 'request_queue_unreadable';
}
