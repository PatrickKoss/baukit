import { readAccountHint, type AccountHint } from './browser-session-support.js';

/** What the tabs of one browser share about the session in localStorage. It holds no token or expiry. */
export class SessionRecord {
  private readonly accountKey: string;
  private readonly generationKey: string;
  private readonly endedKey: string;
  private readonly signInKey: string;
  private readonly clearedKey: string;

  public constructor(
    private readonly storage: Storage,
    prefix: string,
  ) {
    this.accountKey = `${prefix}:account`;
    this.generationKey = `${prefix}:session-generation`;
    this.endedKey = `${prefix}:session-ended`;
    this.signInKey = `${prefix}:session-sign-in`;
    this.clearedKey = `${prefix}:session-cleared`;
  }

  public account(): AccountHint | undefined {
    return readAccountHint(this.storage.getItem(this.accountKey));
  }

  public setAccount(account: AccountHint): void {
    this.storage.setItem(this.accountKey, JSON.stringify(account));
    this.storage.removeItem(this.clearedKey);
  }

  public removeAccount(): void {
    this.storage.removeItem(this.accountKey);
    this.storage.setItem(this.clearedKey, 'true');
  }

  /**
   * Whether `removeAccount` took the account away. A tab of a version before the message numbers removes
   * the account without this mark, and it can mean a session before this one.
   */
  public isCleared(): boolean {
    return this.account() === undefined && this.storage.getItem(this.clearedKey) !== null;
  }

  /** Grows with every session that any tab got from the backend or ended there. */
  public generation(): number {
    return this.readCount(this.generationKey);
  }

  /** Tells a tab that waits for its turn that a session message is on its way. */
  public countIssued(): number {
    const grown = this.generation() + 1;
    const next = Number.isSafeInteger(grown) ? grown : 1;
    this.storage.setItem(this.generationKey, String(next));
    return next;
  }

  /** The generation that began with the last sign-in. A refresh does not change it. */
  public signIn(): number {
    return this.readPart(this.signInKey);
  }

  public countSignIn(): void {
    this.storage.setItem(this.signInKey, String(this.countIssued()));
  }

  /** The generation that began when the backend last said that a session ended. */
  public ended(): number {
    return this.readPart(this.endedKey);
  }

  public countEnded(): void {
    this.storage.setItem(this.endedKey, String(this.countIssued()));
  }

  /** A number that the generation has not reached is not from this counter, so it counts as missing. */
  private readPart(key: string): number {
    const value = this.readCount(key);
    return value <= this.generation() ? value : 0;
  }

  private readCount(key: string): number {
    const value = Number(this.storage.getItem(key));
    return Number.isSafeInteger(value) && value >= 0 ? value : 0;
  }
}
