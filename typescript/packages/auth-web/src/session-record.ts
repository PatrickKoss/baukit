import { unverifiedTokenAccount } from '@baukit/api-runtime/token-account';

import {
  readAccountHint,
  readSessionAccount,
  readStoredJson,
  type AccountHint,
} from './browser-session-support.js';
import type { ErasedProfile, SessionAccount } from './session-events.js';
import type { SessionEnd } from './session-response.js';

/** What the tabs of one browser share about the session in localStorage. It holds no token or expiry. */
export class SessionRecord {
  private readonly accountKey: string;
  private readonly tokenAccountKey: string;
  private readonly generationKey: string;
  private readonly endedKey: string;
  private readonly signInKey: string;
  private readonly clearedKey: string;

  public constructor(
    private readonly storage: Storage,
    prefix: string,
  ) {
    this.accountKey = `${prefix}:account`;
    this.tokenAccountKey = `${prefix}:token-account`;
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
    this.storage.removeItem(this.tokenAccountKey);
    this.storage.setItem(this.clearedKey, 'true');
  }

  /** A tab of an older version takes only the account away, and this record names the same person. */
  public forgetEndedAccount(): void {
    if (this.account() === undefined) this.storage.removeItem(this.tokenAccountKey);
  }

  public issued(accessToken: string, options: { readonly newSignIn: boolean }): void {
    if (options.newSignIn) this.countSignIn();
    else this.countIssued();
    this.keepTokenAccount(accessToken);
  }

  /** When the backend refuses a renewal, this alone tells whose data has to go. */
  private keepTokenAccount(accessToken: string): void {
    const account = unverifiedTokenAccount(accessToken);
    if (account === undefined) this.storage.removeItem(this.tokenAccountKey);
    else this.storage.setItem(this.tokenAccountKey, JSON.stringify(account));
  }

  /** A tab of an older version changes only the account, so a token of another account counts as missing. */
  public tokenAccount(): SessionAccount | undefined {
    const account = readSessionAccount(readStoredJson(this.storage.getItem(this.tokenAccountKey)));
    return account?.subject === this.account()?.subject ? account : undefined;
  }

  /**
   * Whose data an answer of the backend is about. Names nobody when another tab got a token since `asked`
   * was read, because the answer is about the session before.
   */
  public erasedProfile(
    end: SessionEnd,
    asked: SessionAccount | undefined,
  ): ErasedProfile | undefined {
    if (end !== 'profile_erased') return undefined;
    const isSame = asked !== undefined && this.tokenAccount()?.tokenId === asked.tokenId;
    return isSame ? { account: asked } : {};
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
  private countIssued(): number {
    const grown = this.generation() + 1;
    const next = Number.isSafeInteger(grown) ? grown : 1;
    this.storage.setItem(this.generationKey, String(next));
    return next;
  }

  /** The generation that began with the last sign-in. A refresh does not change it. */
  public signIn(): number {
    return this.readPart(this.signInKey);
  }

  private countSignIn(): void {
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
