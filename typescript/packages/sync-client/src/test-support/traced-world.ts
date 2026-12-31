import {
  createApiFetch,
  IDEMPOTENCY_KEY_HEADER,
  type AccountBoundFetch,
} from '@baukit/api-runtime';
import { isRecord } from '@baukit/type-guards';

import type { AppliedAnswer } from '../requests/contracts.js';
import {
  conformanceToken,
  DAY_MS,
  errorAnswer,
  RECEIPT_FORGOTTEN_MS,
} from '../requests/conformance-server.js';
import type { RequestConformanceStore } from '../requests/conformance-storage.js';
import {
  ConformanceApp,
  ConformanceWorld,
  REPEAT_FOR_MS,
  type RequestConformanceDevice,
} from '../requests/conformance-world.js';
import { RequestTrace, type TabName } from './request-trace.js';

const EXPIRED = 409;
const REFUSED = 422;
const NETWORK = 'network';
const SERVER = 'server';

/** What happens to a request on its way, and whether the device hears of it. */
export interface Fate {
  readonly at: 'commit' | 'refuse' | 'lose';
  readonly answer: 'arrives' | 'breaks-off' | 'gateway-error';
}

interface Flight {
  readonly send: number;
  readonly key: number;
  readonly meet: (fate: Fate) => void;
}

/** One request, two tabs and a server that answers when the test says so. Each step lands in `trace`. */
export class TracedWorld extends ConformanceWorld {
  readonly trace = new RequestTrace();
  readonly flights = new Set<Flight>();
  /** The next request finds no token and never leaves the device. */
  isTokenMissing = false;
  /** Waits before the answer to a question reaches the device. */
  delayAnswer: () => Promise<void> = () => Promise.resolve();
  private readonly committedAt = new Map<number, number>();
  private readonly oldKeys = new Set<number>();

  override readonly fetch: AccountBoundFetch = this.watchedFetch();

  constructor(
    device: RequestConformanceDevice,
    private readonly partition: string,
  ) {
    super(device);
  }

  openStore(): Promise<RequestConformanceStore> {
    return this.device.open(this.partition).then((store) => this.trace.watchStore(store));
  }

  async openTab(tab: TabName, store: RequestConformanceStore): Promise<ConformanceApp> {
    const { partition } = this;
    const app = this.trace.act(tab, () => new ConformanceApp(this, store, { partition }));
    await app.ready();
    return app;
  }

  /**
   * Days pass only between two turns, because a call ends after a minute. The server keeps a receipt as long
   * as a request with its key is on its way.
   */
  passDays(days: number): void {
    const forgets = this.forgottenAfter(days * DAY_MS);
    const isAwaited = [...this.flights].some(({ key }) => forgets.includes(key));
    if (this.trace.isTurnTaken || isAwaited) return;
    this.wait(days * DAY_MS);
    this.expireKey();
    for (const key of forgets) {
      this.committedAt.delete(key);
      this.trace.log(SERVER, 'Forget', { key });
    }
  }

  private forgottenAfter(milliseconds: number): number[] {
    const ageOf = (at: number) => this.server.now + milliseconds - at;
    return [...this.committedAt]
      .filter(([, at]) => ageOf(at) >= RECEIPT_FORGOTTEN_MS)
      .map(([key]) => key);
  }

  private expireKey(): void {
    const { firstSend } = this.trace;
    if (firstSend === undefined || this.oldKeys.has(firstSend.key)) return;
    if (this.deviceNow - firstSend.atMs < REPEAT_FOR_MS) return;
    this.oldKeys.add(firstSend.key);
    this.trace.log('clock', 'Expire', { key: firstSend.key });
  }

  private watchedFetch(): AccountBoundFetch {
    const callApi = createApiFetch({
      baseUrl: 'https://api.example.test',
      environment: 'test',
      retry: false,
      cooldown: false,
      fetch: (input) => this.transport(new Request(input)),
      sessionSubject: () => this.session?.subject,
      tokenProvider: () => this.token(),
    });
    const fetch: typeof callApi = Object.assign(
      (...[input, init]: Parameters<typeof callApi>) => {
        const key = new Headers(init?.headers).get(IDEMPOTENCY_KEY_HEADER);
        if (key !== null) this.trace.handOver(key);
        return callApi(input, init);
      },
      { accountBound: true as const },
    );
    return fetch;
  }

  private token(): Promise<string> {
    if (this.isTokenMissing) {
      this.isTokenMissing = false;
      return Promise.reject(new TypeError('No connection for a new token.'));
    }
    return Promise.resolve(conformanceToken(this.session?.tokenSubject ?? ''));
  }

  private async transport(request: Request): Promise<Response> {
    if (request.signal.aborted) throw new TypeError('The run is over.');
    if (request.method === 'GET') return this.question(request);
    const key = this.trace.numberOf(request.headers.get(IDEMPOTENCY_KEY_HEADER) ?? '');
    const send = this.trace.putOnItsWay();
    const { url, method, headers } = request;
    const body = request.text();
    const { fate, flight } = await this.meetFate(send, key);
    return this.arrive(new Request(url, { method, headers, body: await body }), flight, fate);
  }

  private meetFate(send: number, key: number): Promise<{ fate: Fate; flight: Flight }> {
    return new Promise((resolve) => {
      const flight: Flight = {
        send,
        key,
        meet: (fate) => {
          resolve({ fate, flight });
        },
      };
      this.flights.add(flight);
    });
  }

  /** The server handles a request also when the run that sent it is over. */
  private async arrive(request: Request, flight: Flight, fate: Fate): Promise<Response> {
    let answer = errorAnswer(503, 'unavailable');
    if (fate.at === 'lose') {
      this.flights.delete(flight);
      this.trace.log(NETWORK, 'Lose', { send: flight.send });
    } else {
      this.server.next((commit) => {
        this.flights.delete(flight);
        const isRefused = fate.at === 'refuse' && !this.committedAt.has(flight.key);
        return isRefused ? this.refuse(flight) : this.commit(flight, commit);
      });
      const said = await this.server.fetch(request);
      if (fate.answer === 'arrives') answer = said;
    }
    if (fate.answer === 'breaks-off') throw new TypeError('The connection was lost.');
    return answer;
  }

  private refuse({ send }: Flight): Response {
    this.trace.log(SERVER, 'Refuse', { send });
    return errorAnswer(REFUSED, 'refused');
  }

  private commit({ send, key }: Flight, commit: () => Response): Response {
    const answer = commit();
    if (answer.status === EXPIRED) {
      this.trace.log(SERVER, 'SayExpired', { send });
      return answer;
    }
    if (!this.committedAt.has(key)) this.committedAt.set(key, this.server.now);
    this.trace.log(SERVER, 'Commit', { send }, { effects: this.server.effects.length });
    return answer;
  }

  /** The server says "unknown" while it has no effect and may still get the request. */
  private async question(request: Request): Promise<Response> {
    const mayStillArrive = this.flights.size > 0 && this.server.effects.length === 0;
    this.server.answer = mayStillArrive ? 'unknown' : undefined;
    const answered = this.trace.answerQuestion();
    const response = await this.server.fetch(request);
    const body: unknown = await response.clone().json();
    answered(isRecord(body) ? (body['answer'] as AppliedAnswer) : 'unknown');
    await this.delayAnswer();
    return response;
  }
}
