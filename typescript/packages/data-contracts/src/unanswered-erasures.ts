import { ignoreFailure } from '@baukit/async';

import type { PartitionRegistry } from './partition-registry.js';
import type { OpenScopedPersistenceContext } from './scoped-lifecycle-contracts.js';

interface UnansweredErasuresOptions {
  readonly registry: PartitionRegistry;
  readonly isSelected: (subject: string) => boolean;
  /** Runs when `partitions` changed. */
  readonly changed: () => void;
}

/** The closed partitions of accounts whose deletion got no answer. */
export class UnansweredErasures {
  private found: readonly OpenScopedPersistenceContext[] = [];

  public constructor(private readonly options: UnansweredErasuresOptions) {}

  public get partitions(): readonly OpenScopedPersistenceContext[] {
    return this.found.filter(({ subject }) => !this.options.isSelected(subject));
  }

  public async refresh(): Promise<readonly OpenScopedPersistenceContext[]> {
    const { registry, isSelected, changed } = this.options;
    const unanswered = await ignoreFailure(
      registry.unansweredErasures(),
      'the next sign-out reads the marks again',
    );
    const found = (unanswered ?? []).filter(({ subject }) => !isSelected(subject));
    const isEmpty = found.length === 0 && this.found.length === 0;
    this.found = found;
    if (!isEmpty) changed();
    return found;
  }

  /** Every partition is tried. Rejects with the first failure. */
  public async deleteAll(
    erase: (context: OpenScopedPersistenceContext) => Promise<Error | undefined>,
  ): Promise<void> {
    const failures: unknown[] = [];
    for (const context of await this.refresh()) {
      try {
        const entryError = await erase(context);
        if (entryError !== undefined) failures.push(entryError);
      } catch (cause) {
        failures.push(cause);
      }
    }
    await this.refresh();
    if (failures.length > 0) throw failures[0];
  }
}
