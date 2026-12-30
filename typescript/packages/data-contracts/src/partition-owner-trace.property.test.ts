import {
  traceSinkFromEnv,
  type TraceMap,
  TraceRun,
  type TraceSink,
} from '@baukit/trace-validation';
import fc from 'fast-check';
import { expect, it } from 'vitest';

import {
  InMemoryScopedPersistenceRegistryStore,
  ScopedPersistenceLifecycle,
  type TokenAccount,
} from './index.js';

const NAMESPACE = 'example';
const RUNS = 200;

interface Token {
  readonly id: number;
  readonly session: number;
  readonly issuedAt: number;
}

interface Confirm {
  readonly profile: number;
  readonly token: Token;
}

/** Profiles are numbered in the order the server creates them, and so are sessions and tokens. */
const nameOfProfile = (profile: number): string => `profile-${String(profile)}`;

function accountOf({ id, session, issuedAt }: Token): TokenAccount {
  return {
    issuer: 'issuer',
    subject: 'account',
    tokenIssuedAt: issuedAt,
    tokenId: String(id),
    sessionId: String(session),
  };
}

/** The server and the identity provider of models/ErasedPartitionOwner, for one account. */
class Server {
  private now = 1;
  private live = 0;
  private erasedAt = 0;
  private readonly signedInAt: number[] = [];
  public created = 0;
  public readonly tokens: Token[] = [];
  /** Answers on their way, by profile and token. The server may give the same one twice. */
  public readonly confirms = new Map<string, Confirm>();
  public readonly refusals = new Map<number, Token>();

  public constructor(private readonly log: EmitEvent) {}

  public tick(): void {
    this.now += 1;
    this.log('Tick', {}, { now: this.now });
  }

  public signIn(): void {
    this.signedInAt.push(this.now);
    this.issue(this.signedInAt.length);
    this.log('SignIn', {}, { tokens: this.tokens.length });
  }

  public renew(session: number): void {
    this.issue(session);
    this.log('Renew', { session }, { tokens: this.tokens.length });
  }

  public get sessions(): number {
    return this.signedInAt.length;
  }

  private issue(session: number): void {
    this.tokens.push({ id: this.tokens.length + 1, session, issuedAt: this.now });
  }

  public ask(token: Token): void {
    if ((this.signedInAt[token.session - 1] ?? 0) <= this.erasedAt) {
      this.refusals.set(token.id, token);
    } else {
      if (this.live === 0) this.live = ++this.created;
      const key = `${String(this.live)}/${String(token.id)}`;
      this.confirms.set(key, { profile: this.live, token });
    }
    this.log('Ask', { token: token.id }, { live: this.live });
  }

  public erase(): void {
    if (this.live === 0) return;
    this.live = 0;
    this.erasedAt = this.now;
    this.log('EraseOnServer', {}, { live: 0 });
  }

  public get liveProfile(): string | undefined {
    return this.live === 0 ? undefined : nameOfProfile(this.live);
  }
}

type EmitEvent = (event: string, args: TraceMap, state: TraceMap) => void;

interface RegistryTokens extends TraceMap {
  readonly owners: number[];
  readonly refused: number[];
}

type App = ScopedPersistenceLifecycle<{ close(): Promise<void> }>;

/** One device. The app remembers its confirmations until it ends, and a second tab only confirms. */
class Device {
  private readonly registry = new InMemoryScopedPersistenceRegistryStore();
  public readonly partitions = new Set<string>();
  private isHeld = false;
  private readonly digests = new Map<string, string>();
  private readonly erased = new Set<string>();
  private app: App | undefined;
  private opened: Confirm | undefined;

  private start(): App {
    return new ScopedPersistenceLifecycle({
      namespace: NAMESPACE,
      registry: this.registry,
      open: ({ subject }) => {
        this.partitions.add(subject);
        return Promise.resolve({ close: () => Promise.resolve() });
      },
      erase: ({ subject }) => {
        this.partitions.delete(subject);
        this.erased.add(subject);
        return Promise.resolve();
      },
      resetUserScopedState: () =>
        this.isHeld ? new Promise<never>(() => undefined) : Promise.resolve(),
      digest: (value) => Promise.resolve(this.digestOf(value)),
    });
  }

  /** Answers at once, so a call on the registry ends before the next timer. */
  private digestOf(value: string): string {
    const known = this.digests.get(value) ?? String(this.digests.size + 1).padStart(32, '0');
    this.digests.set(value, known);
    return known.repeat(2);
  }

  /** The session that opened the selected partition. */
  public get openSession(): number | undefined {
    return this.opened?.token.session;
  }

  /** A running app keeps a profile blocked that it erased, so another confirmation needs a new start. */
  public hasErased(profile: number): boolean {
    return this.erased.has(nameOfProfile(profile));
  }

  public get isRunning(): boolean {
    return this.app !== undefined;
  }

  private running(): App {
    this.app ??= this.start();
    return this.app;
  }

  /** Ends the app without closing the partition. */
  public end(): void {
    this.app = undefined;
    this.erased.clear();
    this.opened = undefined;
  }

  public async close(): Promise<void> {
    await this.running().clear();
    this.opened = undefined;
  }

  public async confirm(answer: Confirm): Promise<void> {
    const app = this.running();
    await app.selectSubject(nameOfProfile(answer.profile), accountOf(answer.token));
    this.opened = app.current() === undefined ? undefined : answer;
  }

  public async confirmElsewhere({ profile, token }: Confirm): Promise<void> {
    await this.start().selectSubject(nameOfProfile(profile), accountOf(token));
  }

  public async refuseOpen(token: Token): Promise<void> {
    if (this.opened === undefined) return;
    const profileId = nameOfProfile(this.opened.profile);
    await this.running().handleAccountErased({ profileId, account: accountOf(token) });
  }

  public async refuse(token: Token): Promise<void> {
    await this.running().handleAccountErased({ account: accountOf(token) });
  }

  /** Ends the app after the call, while the close before it still runs. */
  public async refuseAndEnd(token: Token): Promise<void> {
    const app = this.running();
    this.isHeld = true;
    void app.clear();
    void app.handleAccountErased({ account: accountOf(token) });
    await new Promise((resolve) => setTimeout(resolve, 0));
    this.isHeld = false;
    this.end();
  }

  /** The numbers of the tokens recorded for each profile, 0 without one. */
  public async tokens(created: number): Promise<RegistryTokens> {
    const serialized = await this.registry.read();
    const read = (field: string): number[] => {
      const recorded = recordedTokens(serialized, field);
      return Array.from({ length: created }, (_, index) => {
        return recorded.get(nameOfProfile(index + 1)) ?? 0;
      });
    };
    return { owners: read('owner'), refused: read('refused') };
  }
}

function recordedTokens(serialized: string | null, field: string): Map<string, number> {
  const recorded = new Map<string, number>();
  JSON.parse(serialized ?? '{}', (_key, value: unknown) => {
    if (typeof value !== 'object' || value === null) return value;
    const subject: unknown = Reflect.get(value, 'subject');
    const token: unknown = Reflect.get(value, field);
    if (typeof subject === 'string' && typeof token === 'object' && token !== null) {
      recorded.set(subject, Number(Reflect.get(token, 'tokenId')));
    }
    return value;
  });
  return recorded;
}

const operation = fc.record({
  kind: fc.constantFrom(
    ...[
      'tick',
      'sign-in',
      'renew',
      'ask',
      'ask',
      'erase',
      'take',
      'take',
      'take',
      'elsewhere',
      'cut-off',
      'cut-off',
      'close',
      'end',
    ],
  ),
  pick: fc.nat(),
});

function pickFrom<T>(items: Iterable<T>, pick: number): T | undefined {
  const all = [...items];
  return all[pick % Math.max(all.length, 1)];
}

interface Run {
  readonly server: Server;
  readonly device: Device;
  readonly log: EmitEvent;
}

async function endApp({ server, device, log }: Run): Promise<void> {
  if (!device.isRunning) return;
  device.end();
  log('Restart', {}, await device.tokens(server.created));
}

async function closePartition({ server, device, log }: Run): Promise<void> {
  await device.close();
  log('Close', {}, await device.tokens(server.created));
}

async function takeElsewhere(pick: number, { server, device, log }: Run): Promise<void> {
  const answer = pickFrom(server.confirms.values(), pick);
  const { refused } = await device.tokens(server.created);
  if (answer === undefined || refused.some((token) => token !== 0)) return;
  const { profile, token } = answer;
  server.confirms.delete(`${String(profile)}/${String(token.id)}`);
  await device.confirmElsewhere(answer);
  const state = await device.tokens(server.created);
  log('TakeConfirmElsewhere', { profile, token: token.id }, state);
}

async function takeCutOff(pick: number, { server, device, log }: Run): Promise<void> {
  const token = pickFrom(server.refusals.values(), pick);
  if (token === undefined) return;
  server.refusals.delete(token.id);
  await device.refuseAndEnd(token);
  log('EndBeforeRefusal', { token: token.id }, await device.tokens(server.created));
}

async function takeAnswer(pick: number, run: Run): Promise<void> {
  const { server, device, log } = run;
  const answer = pickFrom([...server.confirms.values(), ...server.refusals.values()], pick);
  if (answer === undefined) return;
  if ('profile' in answer) {
    const { profile, token } = answer;
    if (device.openSession !== undefined || device.hasErased(profile)) await endApp(run);
    server.confirms.delete(`${String(profile)}/${String(token.id)}`);
    await device.confirm(answer);
    log('TakeConfirm', { profile, token: token.id }, await device.tokens(server.created));
  } else if (device.openSession === answer.session) {
    server.refusals.delete(answer.id);
    await device.refuseOpen(answer);
    log('TakeNamedRefusal', { token: answer.id }, await device.tokens(server.created));
  } else {
    if (device.openSession !== undefined) await endApp(run);
    server.refusals.delete(answer.id);
    await device.refuse(answer);
    log('TakeRefusal', { token: answer.id }, await device.tokens(server.created));
  }
}

function emitter(sink: TraceSink): EmitEvent {
  return (event, args, state) => {
    sink.emit({ model: 'ErasedPartitionOwner', node: 'device', event, args, state });
  };
}

it('keeps the partition of the live profile, whatever order the answers arrive in', async () => {
  let run = 0;
  let deleted = 0;
  await fc.assert(
    fc.asyncProperty(
      fc.array(operation, { minLength: 20, maxLength: 50, size: 'max' }),
      async (operations) => {
        run += 1;
        const sink = traceSinkFromEnv(new TraceRun('partition_owner', run));
        const log = emitter(sink);
        const server = new Server(log);
        const device = new Device();
        for (const { kind, pick } of operations) {
          const token = pickFrom(server.tokens, pick);
          const before = new Set(device.partitions);
          if (kind === 'tick') server.tick();
          if (kind === 'sign-in') server.signIn();
          if (kind === 'renew' && server.sessions > 0) server.renew(1 + (pick % server.sessions));
          if (kind === 'ask' && token !== undefined) server.ask(token);
          if (kind === 'erase') server.erase();
          if (kind === 'take') await takeAnswer(pick, { server, device, log });
          if (kind === 'elsewhere') await takeElsewhere(pick, { server, device, log });
          if (kind === 'cut-off') await takeCutOff(pick, { server, device, log });
          if (kind === 'close') await closePartition({ server, device, log });
          if (kind === 'end') await endApp({ server, device, log });
          const gone = [...before].filter((name) => !device.partitions.has(name));
          expect(gone).not.toContain(server.liveProfile);
          deleted += gone.length;
        }
        sink.finish();
      },
    ),
    { numRuns: RUNS },
  );
  expect(deleted).toBeGreaterThan(0);
});
