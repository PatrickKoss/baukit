import { ignoreFailure } from '@baukit/async';

import type { SignedOutMessage } from './browser-session-support.js';
import type { SessionEnd } from './session-response.js';

/**
 * A message of another tab that ends this session, unless the backend says that the session stands. It
 * stays until the backend answers, so without an answer the session goes on and the next refresh asks again.
 */
export class SessionDoubt {
  private message: SignedOutMessage | undefined;

  public current(): SignedOutMessage | undefined {
    return this.message;
  }

  /** The message, once the backend refused the session. An erasure that only the backend names counts more. */
  public explanation(end: SessionEnd): SignedOutMessage | undefined {
    const isUnnamed = end === 'profile_erased' && this.message?.erased === undefined;
    return isUnnamed ? undefined : this.message;
  }

  public clear(): void {
    this.message = undefined;
  }

  /** Keeps a doubt that arrived after the request that this answer belongs to. */
  public answered(asked: SignedOutMessage | undefined, newest: SignedOutMessage | undefined): void {
    this.message = newest === asked ? undefined : newest;
  }

  /** Asks after `running`, because the answer to a request from before the message proves nothing. */
  public raise(
    message: SignedOutMessage,
    running: Promise<string | undefined> | undefined,
    refresh: () => Promise<string | undefined>,
  ): void {
    this.message = message;
    const ask = async () => {
      if (running !== undefined) await ignoreFailure(running, 'its caller gets the failure');
      if (this.message === message) await refresh();
    };
    void ignoreFailure(ask(), 'the next refresh asks again');
  }
}
