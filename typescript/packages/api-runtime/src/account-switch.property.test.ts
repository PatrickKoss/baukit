import { traceSinkFromEnv, TraceRun, type TraceSink } from '@baukit/trace-validation';
import { isRecord, isString, parseJson } from '@baukit/type-guards';
import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import { createApiFetch, isAccountChangedError } from './index.js';

const NOBODY = 'none';
const RUNS = 100;
const TIMEOUT_MS = 60_000;
/** The first send, one retry after a 503 and one replay after a 401. */
const MAX_SENDS = 3;
const REQUESTS = ['r1', 'r2', 'r3', 'r4'] as const;

type Answer = 200 | 401 | 503;
const EVENTS = {
  200: 'RequestServed',
  401: 'RequestDenied',
  503: 'RequestUnavailable',
} as const satisfies Record<Answer, string>;

interface Session {
  readonly subject: string;
  version: number;
}

function tokenOf({ subject, version }: Session): string {
  return `header.${btoa(JSON.stringify({ sub: subject, version })).replace(/=+$/u, '')}.signature`;
}

function isClaims(value: unknown): value is { readonly sub: string } {
  return isRecord(value) && isString(value['sub']);
}

function accountOf(authorization: string | null): string {
  const payload = authorization?.split('.')[1];
  if (payload === undefined) return NOBODY;
  return parseJson(atob(payload), isClaims)?.sub ?? 'unreadable';
}

function settle(): Promise<void> {
  return new Promise((resolve) => {
    setImmediate(resolve);
  });
}

function nameOf(request: Request): string {
  return new URL(request.url).pathname.slice(1);
}

/**
 * Runs real API requests on a device whose tokens and responses arrive when the test says so. The
 * subject is unset with each new token until the test shows it, or it lags and still names the
 * account before. A token that was asked for in one session and arrives in the next is the next
 * one's, unless the subjects do not tell the accounts apart: then only a provider that answers for
 * the session it was asked in does.
 * Writes ClientAccountSwitch lines (models/ClientAccountSwitch) when BAUKIT_TRACE_DIR is set.
 */
class Device {
  readonly foreignTokens: string[] = [];
  /** Requests whose answer reached the caller while the device showed another account. */
  readonly foreignAnswers: string[] = [];
  /** Requests whose one token failed with a 401, unrecovered, while their account was signed in. */
  readonly lostRecoveries: string[] = [];
  readonly sends = new Map<string, number>();
  readonly #owners = new Map<string, string>();
  readonly #unavailable = new Set<string>();
  readonly #recoveries = new Set<string>();
  readonly #withoutToken = new Set<string>();
  readonly #sentTokens = new Map<string, Set<string | null>>();
  readonly #waiting: ((answer: Answer) => void)[] = [];
  readonly #running: Promise<void>[] = [];
  readonly #sink: TraceSink;
  #session: Session | undefined;
  #shown: string | undefined;

  readonly #fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    retry: { maxRetries: 1, sleep: () => this.#wait().then(() => undefined) },
    sessionSubject: () => this.#shown,
    tokenProvider: () => this.#accessToken(),
    onUnauthorized: async ({ request }) => {
      this.#recoveries.add(nameOf(request));
      this.#emit('RecoveryAsked', { request: nameOf(request) });
      return (await this.#refresh()) ? 'retry-once' : 'handled';
    },
    fetch: async (input, init) => {
      const request = new Request(input, init);
      return this.#serve(nameOf(request), request.headers);
    },
  });

  constructor(sink: TraceSink) {
    this.#sink = sink;
  }

  signIn(subject: string, subjectLags: boolean): void {
    if (this.#session?.subject === subject) return;
    this.#session = { subject, version: 1 };
    this.#emit('SignedIn', { subject });
    if (!subjectLags) this.#hideSubject();
  }

  /** The token enters its renewal window and is replaced in the background. */
  renew(): void {
    if (this.#session === undefined) return;
    this.#session.version += 1;
    this.#hideSubject();
  }

  signOut(subjectLags: boolean): void {
    if (this.#session === undefined) return;
    const { subject } = this.#session;
    this.#session = undefined;
    this.#emit('SignedOut', { subject });
    if (!subjectLags) this.#hideSubject();
  }

  showSubject(): void {
    if (this.#session === undefined || this.#shown === this.#session.subject) return;
    this.#shown = this.#session.subject;
    this.#emit('SubjectShown', { subject: this.#shown });
  }

  #hideSubject(): void {
    if (this.#shown === undefined) return;
    this.#shown = undefined;
    this.#emit('SubjectHidden', {});
  }

  start(): void {
    const request = REQUESTS[this.#owners.size];
    if (request === undefined || this.#session === undefined) return;
    const { subject } = this.#session;
    this.#owners.set(request, subject);
    this.#emit('RequestStarted', { request, subject });
    this.#running.push(this.#run(request));
  }

  finish(index: number, answer: Answer): void {
    const [next] = this.#waiting.splice(index % Math.max(this.#waiting.length, 1), 1);
    next?.(answer);
  }

  async finishAll(): Promise<void> {
    await settle();
    while (this.#waiting.length > 0) {
      this.finish(0, 200);
      await settle();
    }
    await Promise.all(this.#running);
    this.#sink.finish();
  }

  async #run(request: string): Promise<void> {
    const started = this.#shown;
    try {
      await this.#fetch(`/${request}`);
      if (started !== undefined && this.#shown !== undefined && this.#shown !== started) {
        this.foreignAnswers.push(request);
      }
    } catch (error) {
      const refused = isAccountChangedError(error);
      this.#emit(refused ? 'RequestRefused' : 'RequestFailed', { request });
      if (!refused && this.#couldRecover(request)) this.lostRecoveries.push(request);
    }
  }

  #couldRecover(request: string): boolean {
    return (
      this.#session?.subject === this.#owners.get(request) &&
      !this.#withoutToken.has(request) &&
      !this.#recoveries.has(request) &&
      this.#sentTokens.get(request)?.size === 1
    );
  }

  #wait(): Promise<Answer> {
    return new Promise((resolve) => this.#waiting.push(resolve));
  }

  async #accessToken(): Promise<string | null> {
    const asked = this.#session;
    const askedShown = this.#shown;
    await this.#wait();
    const current = this.#session;
    if (asked === undefined || current === undefined) return null;
    const told =
      askedShown !== undefined && this.#shown !== undefined && askedShown !== this.#shown;
    if (current !== asked && !told) return null;
    return tokenOf(current);
  }

  /** Renews the token of the session, unless another account signed in and brought its own. */
  async #refresh(): Promise<boolean> {
    const asked = this.#session;
    await this.#wait();
    if (this.#session === undefined) return false;
    if (this.#session === asked) {
      this.#session.version += 1;
      this.#hideSubject();
    }
    return true;
  }

  async #serve(request: string, headers: Headers): Promise<Response> {
    const token = accountOf(headers.get('authorization'));
    const sent = this.#sentTokens.get(request) ?? new Set();
    this.#sentTokens.set(request, sent.add(headers.get('authorization')));
    if (token === NOBODY) this.#withoutToken.add(request);
    if (token !== NOBODY && token !== this.#owners.get(request)) {
      this.foreignTokens.push(`${request} sent ${token}`);
    }
    this.sends.set(request, (this.sends.get(request) ?? 0) + 1);
    this.#emit('RequestSent', { request, token });
    const answer = await this.#wait();
    const status = token === NOBODY ? 401 : this.#onceUnavailable(request, answer);
    this.#emit(EVENTS[status], { request });
    return new Response(null, { status });
  }

  /** One 503 for each request, so the one retry of the runtime is enough. */
  #onceUnavailable(request: string, answer: Answer): Answer {
    if (answer !== 503) return answer;
    if (this.#unavailable.has(request)) return 200;
    this.#unavailable.add(request);
    return answer;
  }

  #emit(event: string, args: Record<string, string>): void {
    this.#sink.emit({ model: 'ClientAccountSwitch', node: 'tab1', event, args, state: {} });
  }
}

type Step = (device: Device) => void;
const step = fc.oneof(
  {
    weight: 3,
    arbitrary: fc
      .tuple(fc.constantFrom('account-a', 'account-b', 'account-c'), fc.boolean())
      .map(([subject, subjectLags]): Step => (device) => {
        device.signIn(subject, subjectLags);
      }),
  },
  {
    weight: 1,
    arbitrary: fc.boolean().map((subjectLags): Step => (device) => {
      device.signOut(subjectLags);
    }),
  },
  {
    weight: 2,
    arbitrary: fc.constant<Step>((device) => {
      device.renew();
    }),
  },
  {
    weight: 4,
    arbitrary: fc.constant<Step>((device) => {
      device.showSubject();
    }),
  },
  {
    weight: 3,
    arbitrary: fc.constant<Step>((device) => {
      device.start();
    }),
  },
  {
    weight: 8,
    arbitrary: fc
      .tuple(fc.nat({ max: 3 }), fc.constantFrom<Answer>(200, 401, 401, 503, 503))
      .map(([index, answer]): Step => (device) => {
        device.finish(index, answer);
      }),
  },
);

/** The next account signs in during the refresh after a 401, and the subject lags. */
const LAGGING_SUBJECT_AT_REPLAY: Step[] = [
  (device) => {
    device.signIn('account-a', false);
    device.showSubject();
    device.start();
  },
  (device) => {
    device.finish(0, 200);
  },
  (device) => {
    device.finish(0, 401);
  },
  (device) => {
    device.finish(0, 200);
  },
  (device) => {
    device.signIn('account-b', true);
  },
];

/** The token is renewed while the server answers 401. */
const RENEWAL_BEFORE_THE_401: Step[] = [
  (device) => {
    device.signIn('account-a', false);
    device.showSubject();
    device.start();
  },
  (device) => {
    device.finish(0, 200);
  },
  (device) => {
    device.renew();
    device.finish(0, 401);
  },
];

describe('API requests under account switches', () => {
  it(
    'carry only the token of their account, answer only to it and are recovered while it is signed in',
    async () => {
      let run = 0;
      await fc.assert(
        fc.asyncProperty(
          fc.array(step, { minLength: 15, maxLength: 40, size: 'max' }),
          async (steps) => {
            run += 1;
            const device = new Device(traceSinkFromEnv(new TraceRun('request_switch', run)));
            for (const apply of steps) {
              apply(device);
              await settle();
            }
            await device.finishAll();

            expect(device.foreignTokens).toEqual([]);
            expect(device.foreignAnswers).toEqual([]);
            expect(device.lostRecoveries).toEqual([]);
            expect(Math.max(0, ...device.sends.values())).toBeLessThanOrEqual(MAX_SENDS);
          },
        ),
        { numRuns: RUNS, examples: [[LAGGING_SUBJECT_AT_REPLAY], [RENEWAL_BEFORE_THE_401]] },
      );
    },
    TIMEOUT_MS,
  );
});
