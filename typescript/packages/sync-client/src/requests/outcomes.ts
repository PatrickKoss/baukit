import type { RequestOutcome } from './contracts.js';

/** Who waits for the outcome of a request. The first outcome counts, and nobody waits after it. */
export class Outcomes {
  private readonly waiting = new Map<string, (outcome: RequestOutcome) => void>();

  /** Call it before the request is stored, so that no run can settle it unseen. */
  expect(id: string): Promise<RequestOutcome> {
    return new Promise((resolve) => {
      this.waiting.set(id, resolve);
    });
  }

  isExpected(id: string): boolean {
    return this.waiting.has(id);
  }

  settle(outcome: RequestOutcome): void {
    const resolve = this.waiting.get(outcome.id);
    this.waiting.delete(outcome.id);
    resolve?.(outcome);
  }
}
