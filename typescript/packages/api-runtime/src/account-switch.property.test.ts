import { traceSinkFromEnv, TraceRun, type TraceSink } from '@baukit/trace-validation';
import fc from 'fast-check';
import { describe, expect, it } from 'vitest';

import { createApiFetch, isAccountChangedError } from './index.js';

const NOBODY = 'none';
const RUNS = 100;
const TIMEOUT_MS = 60_000;
const UNAUTHORIZED = 401;
const REQUESTS = ['r1', 'r2', 'r3', 'r4'] as const;

interface Session {
  readonly subject: string;
  version: number;
}

function settle(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

/**
 * Runs real API requests on a device whose tokens and responses arrive when the test says so.
 * Writes ClientAccountSwitch lines (models/ClientAccountSwitch) when BAUKIT_TRACE_DIR is set.
 */
class Device {
  readonly foreignTokens: string[] = [];
  readonly sends = new Map<string, number>();
  readonly #owners = new Map<string, string>();
  readonly #waiting: ((denied: boolean) => void)[] = [];
  readonly #running: Promise<void>[] = [];
  readonly #sink: TraceSink;
  #session: Session | undefined;

  readonly #fetch = createApiFetch({
    baseUrl: 'https://api.example.test',
    environment: 'test',
    retry: false,
    sessionSubject: () => this.#session?.subject,
    tokenProvider: () => this.#accessToken(false),
    onUnauthorized: async () =>
      (await this.#accessToken(true)) === null ? 'handled' : 'retry-once',
    fetch: async (input, init) => {
      const request = new Request(input, init);
      return this.#serve(new URL(request.url).pathname.slice(1), request.headers);
    },
  });

  constructor(sink: TraceSink) {
    this.#sink = sink;
  }

  signIn(subject: string): void {
    if (this.#session?.subject === subject) return;
    this.#session = { subject, version: 1 };
    this.#emit('SignedIn', { subject });
  }

  signOut(): void {
    if (this.#session === undefined) return;
    const { subject } = this.#session;
    this.#session = undefined;
    this.#emit('SignedOut', { subject });
  }

  start(): void {
    const request = REQUESTS[this.#owners.size];
    if (request === undefined || this.#session === undefined) return;
    const { subject } = this.#session;
    this.#owners.set(request, subject);
    this.#emit('RequestStarted', { request, subject });
    this.#running.push(this.#run(request));
  }

  finish(index: number, denied: boolean): void {
    const [next] = this.#waiting.splice(index % Math.max(this.#waiting.length, 1), 1);
    next?.(denied);
  }

  async finishAll(): Promise<void> {
    await settle();
    while (this.#waiting.length > 0) {
      this.finish(0, false);
      await settle();
    }
    await Promise.all(this.#running);
    this.#sink.finish();
  }

  async #run(request: string): Promise<void> {
    try {
      await this.#fetch(`/${request}`, { method: 'POST', body: this.#owners.get(request) ?? '' });
    } catch (error) {
      this.#emit(isAccountChangedError(error) ? 'RequestRefused' : 'RequestFailed', { request });
    }
  }

  #wait(): Promise<boolean> {
    return new Promise((resolve) => this.#waiting.push(resolve));
  }

  async #accessToken(refresh: boolean): Promise<string | null> {
    const asked = this.#session;
    await this.#wait();
    if (asked === undefined || this.#session !== asked) return null;
    if (refresh) asked.version += 1;
    return `${asked.subject}.${String(asked.version)}`;
  }

  async #serve(request: string, headers: Headers): Promise<Response> {
    const token = headers.get('authorization')?.replace('Bearer ', '').split('.')[0] ?? NOBODY;
    if (token !== NOBODY && token !== this.#owners.get(request)) {
      this.foreignTokens.push(`${request} sent ${token}`);
    }
    this.sends.set(request, (this.sends.get(request) ?? 0) + 1);
    this.#emit('RequestSent', { request, token });
    const denied = (await this.#wait()) || token === NOBODY;
    this.#emit(denied ? 'RequestDenied' : 'RequestServed', { request });
    return new Response(null, { status: denied ? UNAUTHORIZED : 200 });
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
      .constantFrom('account-a', 'account-b', 'account-c')
      .map((subject): Step => (device) => {
        device.signIn(subject);
      }),
  },
  {
    weight: 1,
    arbitrary: fc.constant<Step>((device) => {
      device.signOut();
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
      .tuple(fc.nat({ max: 3 }), fc.boolean())
      .map(([index, denied]): Step => (device) => {
        device.finish(index, denied);
      }),
  },
);

describe('API requests under account switches', () => {
  it(
    'only ever carry the token of the account that started them',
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
            expect(Math.max(0, ...device.sends.values())).toBeLessThanOrEqual(2);
          },
        ),
        { numRuns: RUNS },
      );
    },
    TIMEOUT_MS,
  );
});
