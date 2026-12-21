import { readAccountHint, type AccountHint } from './browser-session-support.js';

/** What the tabs of one browser share about the session in localStorage. It holds no token or expiry. */
export class SessionRecord {
  private readonly accountKey: string;
  private readonly generationKey: string;
  private readonly endedKey: string;

  public constructor(
    private readonly storage: Storage,
    prefix: string,
  ) {
    this.accountKey = `${prefix}:account`;
    this.generationKey = `${prefix}:session-generation`;
    this.endedKey = `${prefix}:session-ended`;
  }

  public account(): AccountHint | undefined {
    return readAccountHint(this.storage.getItem(this.accountKey));
  }

  public setAccount(account: AccountHint): void {
    this.storage.setItem(this.accountKey, JSON.stringify(account));
  }

  public removeAccount(): void {
    this.storage.removeItem(this.accountKey);
  }

  /** Grows with every session that any tab got from the backend or ended there. */
  public generation(): number {
    return this.read(this.generationKey);
  }

  /** Tells a tab that waits for its turn that a session message is on its way. */
  public countIssued(): number {
    const next = this.generation() + 1;
    this.storage.setItem(this.generationKey, String(next));
    return next;
  }

  /** The generation that began when the backend last said that a session ended. */
  public ended(): number {
    return this.read(this.endedKey);
  }

  public countEnded(): number {
    const next = this.countIssued();
    this.storage.setItem(this.endedKey, String(next));
    return next;
  }

  private read(key: string): number {
    const value = Number(this.storage.getItem(key));
    return Number.isSafeInteger(value) ? value : 0;
  }
}
