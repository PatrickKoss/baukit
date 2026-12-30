import type {
  ClosableScopedPersistence,
  ScopedPersistenceLifecycleState,
} from './scoped-lifecycle-contracts.js';

/** The state of a lifecycle and who listens to it. */
export class LifecycleState<TPersistence extends ClosableScopedPersistence> {
  private state: ScopedPersistenceLifecycleState<TPersistence> = { status: 'signed-out' };
  private readonly listeners = new Set<() => void>();

  public get current(): ScopedPersistenceLifecycleState<TPersistence> {
    return this.state;
  }

  public set current(next: ScopedPersistenceLifecycleState<TPersistence>) {
    this.state = next;
    this.notify();
  }

  public subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => {
      this.listeners.delete(listener);
    };
  }

  public readonly notify = (): void => {
    for (const listener of this.listeners) listener();
  };

  /** The account that the app wants open. A partition that is still closing is not requested. */
  public get requested(): string | undefined {
    if (this.state.status === 'ready') return this.state.partition.subject;
    return this.state.status === 'initializing' ? this.state.subject : undefined;
  }

  public isAnotherRequested(subject: string): boolean {
    return this.requested !== undefined && this.requested !== subject;
  }
}
