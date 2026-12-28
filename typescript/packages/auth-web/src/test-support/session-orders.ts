import { ignoreFailure } from '@baukit/async';
import { isRecord } from '@baukit/type-guards';
import { vi } from 'vitest';

import { BrowserSessionClient } from '../index.js';
import {
  discoveryResponse,
  fakeLocks,
  jsonResponse,
  MemoryStorage,
  required,
  requestUrl,
} from './browser-session.js';
import { CONFIG, LIFETIME_MS } from './session-backend.js';

const HOME = 'https://app.example.test/';
const FIRST_ACCOUNT = 'alice';
const SECOND_ACCOUNT = 'bob';
const TOKEN_SEPARATOR = '/';
/** Longer than a tab waits for the message of another tab. */
const HANDOFF_MS = 2100;
const FLUSH_TURNS = 60;
const SETTLE_ROUNDS = 60;

type Expected =
  | { readonly status: 'signed-in'; readonly tab: number; readonly subject: string }
  | { readonly status: 'signed-out' };

interface OpenTab {
  readonly client: BrowserSessionClient;
  readonly sessionStorage: MemoryStorage;
  readonly inbox: Map<number, unknown[]>;
  readonly deliver: (message: unknown) => void;
  /** The account the app of this tab shows, from the events and answers the client gave it. */
  shown: string | undefined;
  running: number;
  isSigningIn: boolean;
}

type Moves = ReadonlyMap<string, () => void | Promise<void>>;

async function flush(): Promise<void> {
  for (let turn = 0; turn < FLUSH_TURNS; turn += 1) await Promise.resolve();
}

/**
 * Tabs of one browser that share a cookie and a storage. The caller picks which tab acts, and when the
 * backend answers a refresh and each message arrives. Needs fake timers.
 */
export class SessionOrders {
  private readonly localStorage = new MemoryStorage();
  private readonly locks = fakeLocks();
  private readonly tabs: OpenTab[] = [];
  private readonly answers: (() => void)[] = [];
  private cookie: string | undefined;
  private issued = 0;
  private isOffline = false;
  private expected: Expected = { status: 'signed-out' };

  private constructor(
    private readonly now: number,
    private readonly oldTab: number | undefined,
  ) {}

  /** `oldTab` is a tab whose messages have no number, like those of a version before the numbers. */
  public static async signedIn(
    tabCount: number,
    options: { readonly oldTab?: number } = {},
  ): Promise<SessionOrders> {
    const orders = new SessionOrders(1_000_000, options.oldTab);
    for (let index = 0; index < tabCount; index += 1) orders.open(index);
    await orders.signIn(0, FIRST_ACCOUNT);
    await orders.settle();
    for (const tab of orders.tabs) tab.shown = FIRST_ACCOUNT;
    return orders;
  }

  public moves(): Moves {
    const moves = new Map<string, () => void | Promise<void>>();
    const isAnySigningIn = this.tabs.some((tab) => tab.isSigningIn);
    this.tabs.forEach((tab, index) => {
      const name = `tab ${String(index)}`;
      const hasSession = tab.client.hasSession();
      if (hasSession)
        moves.set(`${name} erases`, () => {
          this.erase(tab);
        });
      if (tab.running === 0 && !tab.isSigningIn) {
        if (hasSession) {
          moves.set(`${name} refreshes`, () => {
            this.refresh(tab);
          });
          moves.set(`${name} signs out`, () => {
            this.signOut(tab);
          });
        }
        if (!isAnySigningIn) {
          for (const subject of [FIRST_ACCOUNT, SECOND_ACCOUNT]) {
            moves.set(`${name} signs in ${subject}`, () => this.signIn(index, subject));
          }
        }
      }
      for (const [sender, messages] of tab.inbox) {
        if (messages.length === 0) continue;
        moves.set(`${name} hears tab ${String(sender)}`, () => {
          tab.deliver(messages.shift());
        });
      }
    });
    if (this.answers.length > 0) moves.set('backend answers', () => this.answers.shift()?.());
    return moves;
  }

  public async take(move: string): Promise<void> {
    await required(this.moves().get(move))();
    await flush();
  }

  /** Delivers everything that is on its way and lets every call end. */
  public async settle(): Promise<void> {
    for (let round = 0; round < SETTLE_ROUNDS; round += 1) {
      if (await this.deliverAll()) continue;
      if (this.tabs.every((tab) => tab.running === 0 && !tab.isSigningIn)) return;
      await vi.advanceTimersByTimeAsync(HANDOFF_MS);
      await flush();
    }
    throw new Error('A call never ended.');
  }

  /** What is wrong once everything settled. Every tab must agree on the last sign-in or sign-out. */
  public async problems(): Promise<string[]> {
    const { expected } = this;
    this.isOffline = true;
    const tokens = await Promise.all(this.tabs.map((tab) => this.tokenSubject(tab)));
    const account = this.tabs[0]?.client.account()?.subject;
    const wanted = expected.status === 'signed-in' ? expected.subject : undefined;
    const problems: string[] = [];
    if (account !== wanted) {
      problems.push(`the browser holds ${String(account)}, not ${String(wanted)}`);
    }
    if (expected.status === 'signed-in' && tokens[expected.tab] !== wanted) {
      problems.push(`tab ${String(expected.tab)} signed in and has no token`);
    }
    this.tabs.forEach(({ shown }, index) => {
      for (const [what, subject] of Object.entries({ shows: shown, uses: tokens[index] })) {
        if (subject !== undefined && subject !== wanted) {
          problems.push(`tab ${String(index)} ${what} ${subject}, not ${String(wanted)}`);
        }
      }
    });
    return problems;
  }

  private async deliverAll(): Promise<boolean> {
    let isAnyDelivered = false;
    for (;;) {
      const move = [...this.moves()].find(
        ([name]) => name === 'backend answers' || name.includes(' hears '),
      );
      if (move === undefined) return isAnyDelivered;
      isAnyDelivered = true;
      await move[1]();
      await flush();
    }
  }

  private open(index: number, sessionStorage = new MemoryStorage()): (url: string) => void {
    let currentUrl = HOME;
    let listener: (message: unknown) => void = () => undefined;
    const isOpen = () => this.tabs[index]?.client === client;
    const client = new BrowserSessionClient(CONFIG, {
      fetch: (input, init) => this.answer(requestUrl(input), init?.body),
      crypto: globalThis.crypto,
      localStorage: this.localStorage,
      sessionStorage,
      currentUrl: () => currentUrl,
      navigate: (url) => {
        currentUrl = url;
      },
      replaceUrl: () => {
        currentUrl = HOME;
      },
      now: () => this.now,
      locks: this.locks,
      openChannel: () => ({
        postMessage: (message) => {
          if (isOpen()) this.post(index, message);
        },
        subscribe: (next) => {
          listener = next;
        },
        close: () => undefined,
      }),
    });
    const tab: OpenTab = {
      client,
      sessionStorage,
      inbox: new Map(),
      deliver: (message) => {
        listener(message);
      },
      shown: client.account()?.subject,
      running: 0,
      isSigningIn: false,
    };
    this.tabs[index] = tab;
    client.onSessionExpired(({ reason }) => {
      tab.shown = undefined;
      if (reason === 'account_changed') void this.showNextAccount(tab);
    });
    return (query) => {
      const state = required(new URL(currentUrl).searchParams.get('state'));
      currentUrl = `${HOME}?${query}&state=${state}`;
    };
  }

  private async showNextAccount(tab: OpenTab): Promise<void> {
    const next = await this.tokenSubject(tab);
    if (tab.client.hasSession()) tab.shown = next;
  }

  private async tokenSubject({ client }: OpenTab): Promise<string | undefined> {
    const token = await ignoreFailure(client.getAccessToken(), 'an offline tab has no new token');
    return token?.split(TOKEN_SEPARATOR)[0];
  }

  private post(sender: number, message: unknown): void {
    const sent = structuredClone(message);
    if (sender === this.oldTab && isRecord(sent)) delete sent['generation'];
    this.tabs.forEach((tab, index) => {
      if (index === sender) return;
      const messages = tab.inbox.get(sender) ?? [];
      messages.push(structuredClone(sent));
      tab.inbox.set(sender, messages);
    });
  }

  /** The page leaves for the provider and comes back, so the messages for the old page are lost. */
  private async signIn(index: number, subject: string): Promise<void> {
    const returnWith = this.open(index, this.tabs[index]?.sessionStorage);
    const tab = required(this.tabs[index]);
    tab.isSigningIn = true;
    await tab.client.login();
    returnWith(`code=${subject}`);
    void tab.client.handleCallback().then((isSignedIn) => {
      tab.isSigningIn = false;
      if (!isSignedIn) return;
      tab.shown = subject;
      this.expected = { status: 'signed-in', tab: index, subject };
    });
  }

  private refresh(tab: OpenTab): void {
    this.track(tab, tab.client.getAccessToken({ forceRefresh: true }));
  }

  private signOut(tab: OpenTab): void {
    const signOut = tab.client.logout().then(() => {
      if (tab.client.account() === undefined) this.expected = { status: 'signed-out' };
      if (!tab.client.hasSession()) tab.shown = undefined;
    });
    this.track(tab, signOut);
  }

  private erase(tab: OpenTab): void {
    tab.client.clearSession({ reason: 'profile_erased', erased: { profileId: 'profile' } });
    this.expected = { status: 'signed-out' };
  }

  private track(tab: OpenTab, call: Promise<unknown>): void {
    tab.running += 1;
    void call.finally(() => {
      tab.running -= 1;
    });
  }

  private answer(url: string, body: RequestInit['body']): Promise<Response> {
    if (this.isOffline) return Promise.reject(new TypeError('offline'));
    if (url.endsWith('/openid-configuration')) return Promise.resolve(discoveryResponse());
    if (url.endsWith('/logout')) {
      this.cookie = undefined;
      return Promise.resolve(new Response(null, { status: 204 }));
    }
    if (url.endsWith('/exchange')) {
      const isSecond = typeof body === 'string' && body.includes(`"${SECOND_ACCOUNT}"`);
      return Promise.resolve(this.issue(isSecond ? SECOND_ACCOUNT : FIRST_ACCOUNT));
    }
    const subject = this.cookie;
    return new Promise((resolve) => {
      this.answers.push(() => {
        resolve(subject === undefined ? jsonResponse({}, 401) : this.issue(subject));
      });
    });
  }

  private issue(subject: string): Response {
    this.cookie = subject;
    this.issued += 1;
    return jsonResponse({
      accessToken: `${subject}${TOKEN_SEPARATOR}${String(this.issued)}`,
      expiresAt: this.now + LIFETIME_MS,
      subject,
    });
  }
}
