import fc from 'fast-check';
import { expect, it } from 'vitest';

import {
  InMemoryScopedPersistenceRegistryStore,
  ScopedPersistenceLifecycle,
  type TokenAccount,
} from './index.js';

interface Session {
  readonly id: string;
  readonly subject: string;
  readonly signedInAt: number;
  token: TokenAccount;
}

/**
 * The identity provider and the backend. As in the real one, the fence compares the sign-in with the
 * erasure in a finer unit than the whole seconds of `iat`.
 */
class Server {
  public seconds = 1;
  private step = 0;
  private count = 0;
  private readonly profiles = new Map<string, string>();
  private readonly erasedAt = new Map<string, number>();
  public readonly erasedProfiles = new Set<string>();
  public readonly sessions: Session[] = [];

  public constructor(private readonly namesSessions: boolean) {}

  private issue(subject: string, sessionId: string): TokenAccount {
    this.count += 1;
    const named = this.namesSessions ? { sessionId } : {};
    const tokenId = `token-${String(this.count)}`;
    return { issuer: 'issuer', subject, tokenIssuedAt: this.seconds, tokenId, ...named };
  }

  public signIn(subject: string): void {
    const signedInAt = ++this.step;
    const id = `session-${String(signedInAt)}`;
    this.sessions.push({ id, subject, signedInAt, token: this.issue(subject, id) });
  }

  /** Without session ids the client must not renew a session that a newer sign-in replaced. */
  public renew(session: Session): void {
    const newest = this.sessions.filter(({ subject }) => subject === session.subject).at(-1);
    if (this.namesSessions || newest === session) {
      session.token = this.issue(session.subject, session.id);
    }
  }

  public erase(subject: string): void {
    const profile = this.profiles.get(subject);
    if (profile === undefined) return;
    this.erasedProfiles.add(profile);
    this.profiles.delete(subject);
    this.erasedAt.set(subject, ++this.step);
  }

  public me({ subject, signedInAt }: Session): string | undefined {
    if (signedInAt <= (this.erasedAt.get(subject) ?? 0)) return undefined;
    const profile = this.profiles.get(subject) ?? `${subject}-profile-${String(++this.step)}`;
    this.profiles.set(subject, profile);
    return profile;
  }
}

function device() {
  const partitions = new Map<string, string>();
  const registry = new InMemoryScopedPersistenceRegistryStore();
  const start = () =>
    new ScopedPersistenceLifecycle({
      namespace: 'example',
      registry,
      open: ({ subject, storeName }) => {
        partitions.set(storeName, subject);
        return Promise.resolve({ close: () => Promise.resolve() });
      },
      erase: ({ storeName }) => Promise.resolve(void partitions.delete(storeName)),
      resetUserScopedState: () => undefined,
    });
  return { partitions, start };
}

const operation = fc.record({
  kind: fc.constantFrom('sign-in', 'renew', 'erase', 'restart', 'open', 'open', 'open'),
  subject: fc.constantFrom('account-a', 'account-a', 'account-a', 'account-b'),
  age: fc.nat(2),
  tab: fc.nat(1),
  passesSecond: fc.boolean(),
});

it('deletes only partitions of erased profiles, whatever tab or old session gets the answer', async () => {
  let deleted = 0;
  await fc.assert(
    fc.asyncProperty(
      fc.boolean(),
      fc.array(operation, { minLength: 20, maxLength: 40, size: 'max' }),
      async (namesSessions, operations) => {
        const server = new Server(namesSessions);
        const { partitions, start } = device();
        const tabs = [start(), start()];
        const opened = new Set<string>();
        for (const { kind, subject, age, tab, passesSecond } of operations) {
          if (passesSecond) server.seconds += 1;
          const session = server.sessions.at(-1 - age);
          if (kind === 'sign-in') server.signIn(subject);
          if (kind === 'erase') server.erase(subject);
          if (kind === 'restart') tabs[tab] = start();
          if (kind === 'renew' && session !== undefined) server.renew(session);
          if (kind !== 'open' || session === undefined) continue;
          const profile = server.me(session);
          const app = tabs[tab] ?? start();
          if (profile === undefined) {
            await Promise.all([app.clear(), app.handleAccountErased({ account: session.token })]);
          } else {
            await app.selectSubject(profile, session.token);
            opened.add(profile);
          }
          const left = new Set(partitions.values());
          for (const name of opened) {
            if (left.has(name)) continue;
            expect(server.erasedProfiles).toContain(name);
            deleted += 1;
          }
        }
      },
    ),
    { numRuns: 500 },
  );
  expect(deleted).toBeGreaterThan(0);
});

it('deletes the partition when the session that opened it is refused', async () => {
  await fc.assert(
    fc.asyncProperty(fc.boolean(), fc.boolean(), async (namesSessions, isRenewed) => {
      const server = new Server(namesSessions);
      const { partitions, start } = device();
      server.signIn('account-a');
      const [session] = server.sessions;
      if (session === undefined) throw new Error('no session');
      await start().selectSubject(server.me(session) ?? '', session.token);
      server.erase('account-a');
      if (isRenewed) {
        server.seconds += 1;
        server.renew(session);
      }
      expect(server.me(session)).toBeUndefined();

      await start().handleAccountErased({ account: session.token });

      expect(partitions.size).toBe(0);
    }),
  );
});
