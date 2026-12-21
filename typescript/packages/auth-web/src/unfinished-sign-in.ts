/**
 * Notes in this tab that a sign-in took its code and has no answer yet. The code itself is gone after
 * that, so a reload can only report that the sign-in stopped.
 */
export class UnfinishedSignIn {
  public constructor(
    private readonly storage: Storage,
    private readonly key: string,
  ) {}

  public begin(): void {
    this.storage.setItem(this.key, '1');
  }

  public end(): void {
    this.storage.removeItem(this.key);
  }

  /** Reports it once. */
  public take(): boolean {
    const isUnfinished = this.storage.getItem(this.key) !== null;
    if (isUnfinished) this.end();
    return isUnfinished;
  }
}
