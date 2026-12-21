/** How long a tab that waited for the refresh lock waits for the winner's token. */
export const SESSION_HANDOFF_TIMEOUT_MS = 2000;

/** Lets a tab that got its turn wait for the message of the tab that had it before. */
export class SessionHandoff {
  private readonly waiters = new Set<() => void>();

  /** Resolves when another tab's session message arrives or the handoff times out. */
  public next(): Promise<void> {
    return new Promise((resolve) => {
      const done = () => {
        clearTimeout(timer);
        this.waiters.delete(done);
        resolve();
      };
      const timer = setTimeout(done, SESSION_HANDOFF_TIMEOUT_MS);
      this.waiters.add(done);
    });
  }

  public arrived(): void {
    for (const done of [...this.waiters]) {
      done();
    }
  }
}
