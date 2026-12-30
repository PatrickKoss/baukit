import {
  isApiError,
  isApiUnavailableError,
  isHttpError,
  isNetworkError,
  type ApiRequestInit,
} from '@baukit/api-runtime';
import { fullJitterBackoffMs } from '@baukit/api-runtime/backoff';
import { ignoreFailure } from '@baukit/async';
import { isRecord, parseJson } from '@baukit/type-guards';

import type { SecureStoragePort } from './native-oidc-types.js';
import { OidcError } from '@baukit/api-runtime/oidc-error';

const UNAUTHORIZED = 401;
const FORBIDDEN = 403;
const TOO_MANY_REQUESTS = 429;
const FIRST_SERVER_ERROR = 500;
/** Half of the wait is fixed and half is random, so the waits grow from 1 s to 30 s. */
const HALF_WAIT = { baseDelayMs: 1_000, maxDelayMs: 15_000 };

/** How long a start waits for the server before it opens the profile saved on the device. */
export const SAVED_PROFILE_WAIT_MS = 5_000;

/** The profile that the server names for a sign-in, and the subject of that sign-in. */
export interface ConfirmedProfile {
  readonly id: string;
  readonly subject: string;
}

/** Keeps which profile the server confirmed last. It stores the profile ID and the subject, nothing else. */
export class ServerProfileConfirmation {
  private writes: Promise<void> = Promise.resolve();
  private generation = 0;

  public constructor(
    private readonly storage: SecureStoragePort,
    private readonly key: string,
  ) {}

  /** Does nothing when a later `remember` or `erase` overtakes it. */
  public remember({ id, subject }: ConfirmedProfile): Promise<void> {
    this.generation += 1;
    const { generation } = this;
    return this.write(async () => {
      if (generation !== this.generation) return;
      await this.storage.set(this.key, JSON.stringify({ id, subject }));
    });
  }

  /** The profile confirmed for this subject. It never returns a profile of another subject. */
  public async read(subject: string): Promise<ConfirmedProfile | undefined> {
    await this.writes;
    const { generation } = this;
    const stored = await this.storage.get(this.key);
    if (stored === null || generation !== this.generation) return undefined;
    const profile = parseJson(stored, isConfirmedProfile);
    return profile?.subject === subject ? profile : undefined;
  }

  public erase(): Promise<void> {
    this.generation += 1;
    return this.write(() => this.storage.delete(this.key));
  }

  private write(operation: () => Promise<void>): Promise<void> {
    const result = this.writes.then(operation);
    this.writes = result.catch(() => undefined);
    return result;
  }
}

function isConfirmedProfile(value: unknown): value is ConfirmedProfile {
  return (
    isRecord(value) &&
    typeof value['id'] === 'string' &&
    value['id'].trim() !== '' &&
    typeof value['subject'] === 'string'
  );
}

/**
 * `profileId` says whose local data may be open. `profile` is what the server answered. A profile that
 * only the device remembers has no `profile`, so nothing can read a missing name or feature from it.
 */
export interface ServerProfileState<TProfile extends ConfirmedProfile> {
  readonly profileId?: string;
  readonly profile?: TProfile;
  readonly error?: Error;
}

/** Hand it to the `fetch` of `@baukit/api-runtime`. */
export type ProfileRequest = Pick<ApiRequestInit, 'passNetworkHold'>;

export interface ServerProfileSessionOptions<TProfile extends ConfirmedProfile> {
  readonly subject: string;
  /** Reads the profile of the signed-in account from the server. */
  readonly read: (request: ProfileRequest) => Promise<TProfile>;
  readonly confirmation: ServerProfileConfirmation;
  /** The error for an answer that names another subject. */
  readonly subjectMismatch: () => Error;
  readonly onChange: (state: ServerProfileState<TProfile>) => void;
  /** Defaults to `SAVED_PROFILE_WAIT_MS`. */
  readonly savedProfileWaitMs?: number;
}

function isTemporary(cause: unknown): boolean {
  if (isApiError(cause) || isHttpError(cause)) {
    return cause.status === TOO_MANY_REQUESTS || cause.status >= FIRST_SERVER_ERROR;
  }
  if (cause instanceof OidcError) return cause.retryable;
  return isApiUnavailableError(cause) || (isNetworkError(cause) && !cause.aborted);
}

function isRefusal(cause: unknown): boolean {
  if (!isApiError(cause) && !isHttpError(cause)) return false;
  return cause.status === UNAUTHORIZED || cause.status === FORBIDDEN;
}

/** The wait before the next read, never shorter than the `retryAt` of the failure. */
function retryDelayMs(cause: unknown, failures: number): number {
  const fixed = fullJitterBackoffMs(failures, { ...HALF_WAIT, random: () => 1 });
  const backoff = fixed + fullJitterBackoffMs(failures, HALF_WAIT);
  return isApiUnavailableError(cause) ? Math.max(backoff, cause.retryAt - Date.now()) : backoff;
}

/**
 * Finds out which profile belongs to one signed-in subject, also without the server.
 *
 * It opens the profile that this device confirmed earlier for the same subject when the server fails
 * for a while, or does not answer in time. It keeps asking, and the answer of the server decides: 401,
 * 403 and another subject close the profile and erase the saved confirmation. After any other lasting
 * error, such as an answer that cannot be read, it stops asking until the next `ask`. An open profile
 * stays open then, and the state has the error beside it.
 */
export class ServerProfileSession<TProfile extends ConfirmedProfile> {
  private state: ServerProfileState<TProfile> = {};
  private round = 0;
  private verdicts = 0;
  private retryTimer: ReturnType<typeof setTimeout> | undefined;
  private readonly savedProfileTimer: ReturnType<typeof setTimeout>;

  public constructor(private readonly options: ServerProfileSessionOptions<TProfile>) {
    this.savedProfileTimer = setTimeout(() => {
      void this.openSaved();
    }, options.savedProfileWaitMs ?? SAVED_PROFILE_WAIT_MS);
  }

  /**
   * Asks the server until it answers. A later call replaces an earlier one, an open profile stays
   * open. `read` gets `request` for the first read only, so with `passNetworkHold: true` for a press on
   * "Try again" the later reads still respect the hold after network failures.
   */
  public ask(onConfirmed: (profile: TProfile) => void, request: ProfileRequest = {}): void {
    this.round += 1;
    clearTimeout(this.retryTimer);
    this.readProfile(this.round, 0, onConfirmed, request);
  }

  public dropError(): void {
    const { error, ...open } = this.state;
    if (error !== undefined) this.publish(open);
  }

  public stop(): void {
    this.round += 1;
    this.settle();
  }

  private readProfile(
    round: number,
    failures: number,
    onConfirmed: (profile: TProfile) => void,
    request: ProfileRequest = {},
  ): void {
    this.options.read(request).then(
      (profile) => {
        if (round === this.round) this.accept(profile, onConfirmed);
      },
      (cause: unknown) => {
        if (round !== this.round) return;
        const error =
          cause instanceof Error ? cause : new Error('Could not confirm the server profile.');
        if (!isTemporary(cause)) {
          if (isRefusal(cause)) this.close(error);
          else this.giveUp(error);
          return;
        }
        this.retryTimer = setTimeout(
          () => {
            this.readProfile(round, failures + 1, onConfirmed);
          },
          retryDelayMs(cause, failures),
        );
        void this.openSaved(error);
      },
    );
  }

  private accept(profile: TProfile, onConfirmed: (profile: TProfile) => void): void {
    const { confirmation, subject, subjectMismatch } = this.options;
    if (profile.subject !== subject) {
      this.close(subjectMismatch());
      return;
    }
    this.settle();
    onConfirmed(profile);
    this.publish({ profileId: profile.id, profile });
    void ignoreFailure(
      confirmation.remember(profile),
      'without a saved confirmation the next start waits for the server',
    );
  }

  private close(error: Error): void {
    this.settle();
    forgetConfirmation(this.options.confirmation);
    this.publish({ error });
  }

  private giveUp(error: Error): void {
    this.settle();
    this.publish({ ...this.state, error });
  }

  private settle(): void {
    this.verdicts += 1;
    clearTimeout(this.savedProfileTimer);
    clearTimeout(this.retryTimer);
  }

  private async openSaved(error?: Error): Promise<void> {
    const { round, verdicts } = this;
    const failed = error === undefined ? {} : { error };
    if (this.state.profileId !== undefined) {
      this.publish({ ...this.state, ...failed });
      return;
    }
    const saved = await ignoreFailure(
      this.options.confirmation.read(this.options.subject),
      'the storage can be locked while the app starts in the background, the next failure reads it again',
    );
    if (verdicts !== this.verdicts || (error !== undefined && round !== this.round)) return;
    this.publish({
      ...this.state,
      ...failed,
      ...(saved === undefined ? {} : { profileId: saved.id }),
    });
  }

  private publish(state: ServerProfileState<TProfile>): void {
    this.state = state;
    this.options.onChange(state);
  }
}

/** Erases the saved confirmation. A device that cannot erase it still opens it for its subject only. */
export function forgetConfirmation(confirmation: ServerProfileConfirmation): void {
  void ignoreFailure(confirmation.erase(), 'the confirmation opens only for the subject it names');
}
