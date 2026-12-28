import type { SessionMessage, SignedOutMessage } from './browser-session-support.js';
import type { SessionRecord } from './session-record.js';

/**
 * Tells whether a message from another tab is about a session before the one this tab knows. The number
 * belongs to the sign-in, so a refresh in one tab never makes the sign-out of another tab look old.
 */
export class SessionOrder {
  private held: number;
  private ended: number | undefined;

  public constructor(private readonly record: SessionRecord) {
    this.held = record.signIn();
  }

  /** The newest sign-in that this tab can know. */
  public latest(): number {
    return Math.max(this.held, this.record.signIn());
  }

  public hold(signIn = this.record.signIn()): void {
    this.held = signIn;
    this.ended = undefined;
  }

  /** A late message about an earlier sign-in changes nothing, unless the counter started again since. */
  public end(signIn = this.latest()): void {
    const known = this.ended ?? signIn;
    this.ended = known > this.record.signIn() ? signIn : Math.max(signIn, known);
  }

  /** The counter in the storage starts again when the browser clears it, so the smaller number counts. */
  public isOutdated({ type, generation }: SessionMessage): boolean {
    if (generation === undefined) return type === 'session' && this.record.account() === undefined;
    const stored = this.record.signIn();
    if (generation < Math.min(this.held, stored)) return true;
    if (type === 'signed-out' || this.ended === undefined) return false;
    return generation <= this.ended && this.ended <= stored;
  }

  /**
   * A tab of a version before the numbers can mean the session of this tab or one before it. Returns how
   * this session ends when the backend refuses it, and nothing when the message can be believed as it is.
   *
   * Such a tab sends `cleared` when the person signs out, before it asks the backend. It removes the
   * account from the storage first, and a sign-in puts one there, so an account that is missing means that
   * the sign-out came last.
   */
  public doubt(message: SessionMessage, hasToken: boolean): SignedOutMessage | undefined {
    if (message.generation !== undefined) return undefined;
    const account = this.record.account();
    if (account === undefined && !hasToken) return undefined;
    if (message.type === 'signed-out') {
      return account === undefined && message.cause === 'cleared' ? undefined : message;
    }
    if (account?.subject === message.subject) return undefined;
    return { type: 'signed-out', cause: 'signed_out' };
  }
}
