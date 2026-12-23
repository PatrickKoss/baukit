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

/** One device that starts the app again for each answer, so it never knows a profile. */
class Device {
  private readonly registry = new InMemoryScopedPersistenceRegistryStore();
  public readonly partitions = new Set<string>();

  private start(): ScopedPersistenceLifecycle<{ close(): Promise<void> }> {
    return new ScopedPersistenceLifecycle({
      namespace: NAMESPACE,
      registry: this.registry,
      open: ({ subject }) => {
        this.partitions.add(subject);
        return Promise.resolve({ close: () => Promise.resolve() });
      },
      erase: ({ subject }) => Promise.resolve(void this.partitions.delete(subject)),
      resetUserScopedState: () => undefined,
    });
  }

  public async confirm({ profile, token }: Confirm): Promise<void> {
    await this.start().selectSubject(nameOfProfile(profile), accountOf(token));
  }

  public async refuse(token: Token): Promise<void> {
    await this.start().handleAccountErased({ account: accountOf(token) });
  }

  /** The number of the token recorded for each profile, 0 without a partition. */
  public async owners(created: number): Promise<number[]> {
    const recorded = recordedTokens(await this.registry.read());
    return Array.from({ length: created }, (_, index) => {
      return recorded.get(nameOfProfile(index + 1)) ?? 0;
    });
  }
}

function recordedTokens(serialized: string | null): Map<string, number> {
  const recorded = new Map<string, number>();
  JSON.parse(serialized ?? '{}', (_key, value: unknown) => {
    if (typeof value !== 'object' || value === null) return value;
    const subject: unknown = Reflect.get(value, 'subject');
    const owner: unknown = Reflect.get(value, 'owner');
    if (typeof subject === 'string' && typeof owner === 'object' && owner !== null) {
      recorded.set(subject, Number(Reflect.get(owner, 'tokenId')));
    }
    return value;
  });
  return recorded;
}

const operation = fc.record({
  kind: fc.constantFrom('tick', 'sign-in', 'renew', 'ask', 'ask', 'erase', 'take', 'take', 'take'),
  pick: fc.nat(),
});

function pickFrom<T>(items: Iterable<T>, pick: number): T | undefined {
  const all = [...items];
  return all[pick % Math.max(all.length, 1)];
}

async function takeAnswer(
  pick: number,
  { server, device, log }: { server: Server; device: Device; log: EmitEvent },
): Promise<void> {
  const answer = pickFrom([...server.confirms.values(), ...server.refusals.values()], pick);
  if (answer === undefined) return;
  if ('profile' in answer) {
    const { profile, token } = answer;
    server.confirms.delete(`${String(profile)}/${String(token.id)}`);
    await device.confirm(answer);
    const owners = await device.owners(server.created);
    log('TakeConfirm', { profile, token: token.id }, { owners });
  } else {
    server.refusals.delete(answer.id);
    await device.refuse(answer);
    log('TakeRefusal', { token: answer.id }, { owners: await device.owners(server.created) });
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
