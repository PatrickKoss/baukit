import { ignoreFailure } from '@baukit/async';

import { erasureFailure, missingEraseHook, profileErasedError } from './erasure-errors.js';
import type { PartitionRegistry } from './partition-registry.js';
import type {
  AccountErasure,
  ErasedProfile,
  ErasedProfileOutcome,
  FailedErasure,
  OpenScopedPersistenceContext,
} from './scoped-lifecycle-contracts.js';
import type { ScopedPartitionStorage } from './signed-out-partitions.js';

interface PartitionErasuresOptions {
  readonly registry: PartitionRegistry;
  readonly erase: ScopedPartitionStorage['erase'] | undefined;
  readonly isSelected: (subject: string) => boolean;
  /** Runs when an entry of `failed` comes or goes. */
  readonly failuresChanged: () => void;
  readonly deleted: (subject: string) => void;
}

/** Deletes closed partitions of erased profiles and remembers what is not finished. Callers serialize it. */
export class PartitionErasures {
  private readonly outcomes = new Map<string, ErasedProfileOutcome>();
  /** Erasures an earlier process or a failed attempt left behind. */
  private readonly unfinished = new Map<string, OpenScopedPersistenceContext>();
  private hasReadRegistry = false;
  private readonly failures = new Map<string, FailedErasure>();

  public constructor(private readonly options: PartitionErasuresOptions) {}

  public get failed(): readonly FailedErasure[] {
    return [...this.failures.values()];
  }

  /** The profile whose deletion failed with `cause`. */
  public subjectOf(cause: unknown): string | undefined {
    return this.failed.find(({ error }) => error === cause)?.subject;
  }

  public outcomeOf(subject: string): ErasedProfileOutcome | undefined {
    return this.outcomes.get(subject);
  }

  public setOutcome(subject: string, outcome: ErasedProfileOutcome): void {
    this.outcomes.set(subject, outcome);
  }

  public isUnfinished(subject: string): boolean {
    return this.unfinished.has(subject);
  }

  /** The marks that an earlier process left count until a partition opens. */
  public skipEarlierMarks(): void {
    this.hasReadRegistry = true;
  }

  public tryAgainLater(context: OpenScopedPersistenceContext): void {
    this.unfinished.set(context.subject, context);
  }

  public recordFailure(
    context: OpenScopedPersistenceContext,
    { error, dataDeleted }: Omit<FailedErasure, 'subject'>,
  ): void {
    const { subject } = context;
    this.tryAgainLater(context);
    this.failures.set(subject, { subject, error, dataDeleted });
    this.options.failuresChanged();
  }

  /**
   * Stores a report before the running transition ends, so the next start knows it when the app ends first.
   * Returns the subjects that the report proves erased.
   */
  public async reportAccount(
    refused: ErasedProfile,
    isSelected: (subject: string) => boolean,
  ): Promise<readonly string[]> {
    if (refused.account === undefined || this.options.erase === undefined) return [];
    const reported = await ignoreFailure(
      this.options.registry.reportAccountErased(refused, isSelected),
      'eraseAccount reads and writes the registry again and reports the error',
    );
    return reported ?? [];
  }

  /** `reporting` is the result of `reportAccount`. A transition before this call may have deleted those. */
  public async eraseAccount(
    refused: ErasedProfile,
    reporting: Promise<readonly string[]>,
  ): Promise<AccountErasure> {
    if (refused.account === undefined) return 'not-found';
    if (this.options.erase === undefined) throw missingEraseHook();
    const reported = await reporting;
    await this.readEarlierMarks();
    const { outcome, erased } = await this.options.registry.markAccountErased(
      refused,
      this.options.isSelected,
    );
    for (const context of erased) this.tryAgainLater(context);
    await this.finishAll();
    for (const subject of [...erased.map((context) => context.subject), ...reported]) {
      const failure = this.failures.get(subject);
      if (failure !== undefined) throw failure.error;
    }
    const isDeleted = reported.some((subject) => this.outcomeOf(subject)?.cleanup === 'complete');
    return isDeleted ? 'erased' : outcome;
  }

  /** Erases a profile that is not selected. A failure is in `failed`, and `finishAll` tries again. */
  public async eraseUnselected(subject: string): Promise<void> {
    const { erase, registry } = this.options;
    if (erase === undefined) throw missingEraseHook();
    const { partition, registryError } = await registry.findErased(subject);
    if (partition === undefined) return;
    if (registryError !== undefined) {
      await this.settle(partition, async () => {
        await erase(partition);
        return registryError;
      });
      return;
    }
    await ignoreFailure(registry.markErased(subject), 'no deletion depends on the mark');
    await this.finish(partition, erase);
  }

  /** Tries every unfinished erasure. The next call tries the failed ones again. */
  public async finishAll(): Promise<void> {
    const { erase, registry, isSelected } = this.options;
    if (erase === undefined) return;
    await this.readEarlierMarks();
    for (const context of await registry.markClosed(isSelected)) this.tryAgainLater(context);
    for (const context of [...this.unfinished.values()]) {
      await ignoreFailure(this.finish(context, erase), 'kept in failedErasures');
    }
  }

  public finish(
    context: OpenScopedPersistenceContext,
    erase: ScopedPartitionStorage['erase'],
  ): Promise<ErasedProfileOutcome> {
    return this.settle(context, () => this.erasePartition(context, erase));
  }

  public async erasePartition(
    context: OpenScopedPersistenceContext,
    erase: ScopedPartitionStorage['erase'],
  ): Promise<Error | undefined> {
    const marked = await this.options.registry.copyMarker(context.subject);
    if (marked === true) this.tryAgainLater(context);
    return this.deletePartition(context, erase);
  }

  /**
   * Every step can stop and run again. The registry entry goes last, because it names the rest. Returns
   * the error that kept the entry after the data was deleted, and rejects when the data is still there.
   */
  public async deletePartition(
    { subject, storeName }: OpenScopedPersistenceContext,
    erase: ScopedPartitionStorage['erase'],
  ): Promise<Error | undefined> {
    await erase({ subject, storeName });
    const entryError = await this.options.registry.removeErased(subject);
    if (entryError !== undefined) return entryError;
    this.unfinished.delete(subject);
    if (this.failures.delete(subject)) this.options.failuresChanged();
    this.options.deleted(subject);
    return undefined;
  }

  /** Runs a deletion that returns the error left after the data was deleted, and records how it ended. */
  private async settle(
    context: OpenScopedPersistenceContext,
    deletion: () => Promise<Error | undefined>,
  ): Promise<ErasedProfileOutcome> {
    let dataDeleted = false;
    try {
      const entryError = await deletion();
      dataDeleted = entryError !== undefined;
      if (entryError !== undefined) throw entryError;
    } catch (cause) {
      this.recordFailure(context, { error: erasureFailure(cause), dataDeleted });
      throw cause;
    }
    const outcome = { cleanup: 'complete', error: profileErasedError() } as const;
    this.setOutcome(context.subject, outcome);
    return outcome;
  }

  private async readEarlierMarks(): Promise<void> {
    if (this.hasReadRegistry) return;
    for (const context of (await this.options.registry.unfinishedErasures()).values()) {
      this.tryAgainLater(context);
    }
    this.hasReadRegistry = true;
  }
}
