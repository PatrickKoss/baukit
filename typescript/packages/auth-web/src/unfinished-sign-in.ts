/**
 * Notes in this tab that a sign-in took its code and has no answer yet. The code itself is gone after
 * that, so a reload can only report that the sign-in stopped.
 */
export class UnfinishedSignIn {
  private readonly key: string;

  public constructor(
    private readonly storage: Storage,
    storageKeyPrefix: string,
  ) {
    this.key = `${storageKeyPrefix}:unfinished-sign-in`;
  }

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
