import { describe, expect, it, vi } from 'vitest';

import {
  InMemoryScopedPersistenceRegistryStore,
  PersistenceIdentityMismatchError,
  deriveScopedStoreName,
  recheckServerSubjectBeforeSyncAdoption,
  removeScopedPersistenceRegistryEntry,
  resolveScopedStore,
} from './identity.js';
import { ScopedPersistenceLifecycle } from './scoped-lifecycle.js';

const digest = (value: string): Promise<string> =>
  Promise.resolve(value.endsWith(':account-e') ? 'e'.repeat(64) : 'f'.repeat(64));

describe('scoped persistence registry', () => {
  it('derives stable opaque names from an unambiguous namespace and subject encoding', async () => {
    const first = await deriveScopedStoreName('example', 'account-e');
    expect(first).toMatch(/^baukit-scoped-v1-[0-9a-f]{64}$/u);
    await expect(deriveScopedStoreName('example', 'account-e')).resolves.toBe(first);
    await expect(deriveScopedStoreName('exam', 'ple:account-e')).resolves.not.toBe(first);
    await expect(deriveScopedStoreName('', 'account-e')).rejects.toBeInstanceOf(
      PersistenceIdentityMismatchError,
    );
    await expect(deriveScopedStoreName('example', '', digest)).rejects.toMatchObject({
      code: 'persistence_identity_mismatch',
    });
    await expect(
      deriveScopedStoreName('example', 'account-e', () => Promise.resolve('not-sha256')),
    ).rejects.toMatchObject({ code: 'persistence_identity_mismatch' });
  });

  it('keeps E -> F -> E mappings stable', async () => {
    const registry = new InMemoryScopedPersistenceRegistryStore();
    const base = { namespace: 'example', registry, digest } as const;

    const [accountE, accountF] = await Promise.all([
      resolveScopedStore({ ...base, subject: 'account-e' }),
      resolveScopedStore({ ...base, subject: 'account-f' }),
    ]);
    expect(new Set([accountE.storeName, accountF.storeName]).size).toBe(2);
    await expect(resolveScopedStore({ ...base, subject: 'account-e' })).resolves.toEqual(accountE);
    await expect(resolveScopedStore({ ...base, subject: 'account-f' })).resolves.toEqual(accountF);
  });

  it.each(['{truncated', '7', JSON.stringify({ version: 1, namespaces: 'invalid' })])(
    'tells a damaged registry apart: %s',
    async (serialized) => {
      await expect(
        resolveScopedStore({
          namespace: 'example',
          subject: 'account-e',
          registry: new InMemoryScopedPersistenceRegistryStore(serialized),
          digest,
        }),
      ).rejects.toMatchObject({ code: 'persistence_registry_damaged' });
    },
  );

  it.each([
    JSON.stringify({ version: 2, namespaces: [] }),
    JSON.stringify({
      version: 1,
      namespaces: [
        {
          namespace: 'example',
          subjects: [{ subject: 'account-e', storeName: 'forged.db' }],
        },
      ],
    }),
    JSON.stringify({
      version: 1,
      namespaces: [
        {
          namespace: 'example',
          subjects: [
            { subject: 'account-e', storeName: `baukit-scoped-v1-${'e'.repeat(64)}` },
            { subject: 'account-f', storeName: `baukit-scoped-v1-${'e'.repeat(64)}` },
          ],
        },
      ],
    }),
    JSON.stringify({
      version: 1,
      namespaces: [
        {
          namespace: 'first',
          subjects: [{ subject: 'account-e', storeName: `baukit-scoped-v1-${'e'.repeat(64)}` }],
        },
        {
          namespace: 'second',
          subjects: [{ subject: 'account-e', storeName: `baukit-scoped-v1-${'e'.repeat(64)}` }],
        },
      ],
    }),
  ])('fails closed for conflicting registry metadata', async (serialized) => {
    await expect(
      resolveScopedStore({
        namespace: 'example',
        subject: 'account-e',
        registry: new InMemoryScopedPersistenceRegistryStore(serialized),
        digest,
      }),
    ).rejects.toMatchObject({ code: 'persistence_identity_mismatch' });
  });
});

describe('scoped persistence lifecycle', () => {
  describe('profile-erased expiry', () => {
    function createLifecycle() {
      const registry = new InMemoryScopedPersistenceRegistryStore();
      const close = vi.fn(() => Promise.resolve());
      const open = vi.fn(() => Promise.resolve({ close }));
      const erase = vi.fn((_context: { subject: string; storeName: string }) => Promise.resolve());
      const reset = vi.fn();
      const lifecycle = new ScopedPersistenceLifecycle({
        namespace: 'example',
        registry,
        digest,
        open,
        erase,
        resetUserScopedState: reset,
      });
      return { lifecycle, registry, close, open, erase, reset };
    }

    it.each(['open', 'cleared', 'expired'] as const)(
      'erases and unregisters the last partition when it is %s',
      async (status) => {
        const { lifecycle, registry, close, erase } = createLifecycle();
        const partition = await lifecycle.selectSubject('account-e');
        if (status === 'cleared') await lifecycle.clear();
        if (status === 'expired') await lifecycle.handleSessionExpired('account-e');

        const erasure = lifecycle.handleProfileErased('account-e');
        expect(lifecycle.current()).toBeUndefined();
        expect(lifecycle.state).toMatchObject({
          status: 'blocked',
          reason: 'profile-erased',
          cleanup: 'pending',
        });
        await erasure;

        expect(close).toHaveBeenCalledOnce();
        expect(erase).toHaveBeenCalledExactlyOnceWith({
          subject: 'account-e',
          storeName: partition?.storeName,
        });
        expect(close.mock.invocationCallOrder[0]).toBeLessThan(
          erase.mock.invocationCallOrder[0] ?? 0,
        );
        await expect(registry.read()).resolves.toBe('{"version":1,"namespaces":[]}');
        expect(lifecycle.state).toMatchObject({
          status: 'blocked',
          reason: 'profile-erased',
          cleanup: 'complete',
        });
        const completed = lifecycle.state;
        if (completed.status !== 'blocked') throw new Error('Expected a blocked lifecycle.');
        expect(completed.error.message).toBe(
          'The server profile was erased; sign in again to continue.',
        );

        await expect(lifecycle.selectSubject('account-e')).resolves.toBeUndefined();
        expect(lifecycle.state).toEqual(completed);
        if (lifecycle.state.status !== 'blocked') throw new Error('Expected a blocked lifecycle.');
        expect(lifecycle.state.error).toBe(completed.error);

        await lifecycle.handleProfileErased('account-e');
        expect(erase).toHaveBeenCalledOnce();
        expect(lifecycle.state).toMatchObject({ cleanup: 'complete' });
      },
    );

    it('only blocks when no partition was ever selected', async () => {
      const { lifecycle, registry, close, erase, open, reset } = createLifecycle();

      await lifecycle.handleProfileErased('account-e');

      expect(lifecycle.state).toMatchObject({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'complete',
      });
      expect(lifecycle.current()).toBeUndefined();
      expect(close).not.toHaveBeenCalled();
      expect(erase).not.toHaveBeenCalled();
      expect(open).not.toHaveBeenCalled();
      expect(reset).not.toHaveBeenCalled();
      await expect(registry.read()).resolves.toBeNull();
    });

    it('requires the same erase configuration as active-partition erasure', async () => {
      const close = vi.fn(() => Promise.resolve());
      const lifecycle = new ScopedPersistenceLifecycle({
        namespace: 'example',
        registry: new InMemoryScopedPersistenceRegistryStore(),
        digest,
        open: () => Promise.resolve({ close }),
        resetUserScopedState: () => undefined,
      });
      const message = 'Active partition erasure requires a configured persistence erase hook.';

      await expect(lifecycle.handleProfileErased('account-e')).rejects.toThrow(message);
      expect(lifecycle.state).toMatchObject({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'failed',
        error: new Error(message),
      });
      await lifecycle.selectSubject('account-e');
      await expect(lifecycle.eraseActivePartition()).rejects.toThrow(message);
      await expect(lifecycle.handleProfileErased('account-e')).rejects.toThrow(message);
      expect(close).toHaveBeenCalledOnce();
      expect(lifecycle.current()).toBeUndefined();
      expect(lifecycle.state).toMatchObject({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'failed',
        error: new Error(message),
      });
    });

    it('blocks with the deletion error and retains ownership for another cleanup attempt', async () => {
      const { lifecycle, registry, erase } = createLifecycle();
      await lifecycle.selectSubject('account-e');
      const error = new Error('disk unavailable');
      erase.mockRejectedValueOnce(error);

      await expect(lifecycle.handleProfileErased('account-e')).rejects.toBe(error);

      expect(lifecycle.state).toEqual({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'failed',
        error,
      });
      expect(lifecycle.current()).toBeUndefined();
      await expect(registry.read()).resolves.toContain('account-e');
      await expect(lifecycle.selectSubject('account-e')).resolves.toBeUndefined();
      expect(lifecycle.state).toEqual({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'failed',
        error,
      });
      if (lifecycle.state.status !== 'blocked') throw new Error('Expected a blocked lifecycle.');
      expect(lifecycle.state.error).toBe(error);

      await lifecycle.handleProfileErased('account-e');
      expect(erase).toHaveBeenCalledTimes(2);
      await expect(registry.read()).resolves.not.toContain('account-e');
      const completed = lifecycle.state;
      expect(completed).toMatchObject({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'complete',
        error: new Error('The server profile was erased; sign in again to continue.'),
      });
      await expect(lifecycle.selectSubject('account-e')).resolves.toBeUndefined();
      expect(lifecycle.state).toEqual(completed);
    });

    it('blocks with a close failure and retains the partition for another cleanup attempt', async () => {
      const { lifecycle, registry, close, erase } = createLifecycle();
      await lifecycle.selectSubject('account-e');
      const error = new Error('close failed');
      close.mockRejectedValueOnce(error);

      await expect(lifecycle.handleProfileErased('account-e')).rejects.toBe(error);

      expect(lifecycle.state).toEqual({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'failed',
        error,
      });
      expect(lifecycle.current()).toBeUndefined();
      expect(erase).not.toHaveBeenCalled();
      await expect(registry.read()).resolves.toContain('account-e');
      await expect(lifecycle.selectSubject('account-e')).resolves.toBeUndefined();
      expect(lifecycle.state).toMatchObject({ cleanup: 'failed', error });

      await lifecycle.handleProfileErased('account-e');
      expect(lifecycle.state).toMatchObject({ cleanup: 'complete' });
      await expect(registry.read()).resolves.not.toContain('account-e');
    });

    it.each(['account-e', 'account-f'])(
      'serializes a concurrent selection of %s without reopening the erased partition',
      async (subject) => {
        const { lifecycle, open, erase, registry } = createLifecycle();
        const previous = await lifecycle.selectSubject('account-e');
        let finishErase: (() => void) | undefined;
        erase.mockReturnValueOnce(
          new Promise<void>((resolve) => {
            finishErase = resolve;
          }),
        );
        const erasure = lifecycle.handleProfileErased('account-e');
        await vi.waitFor(() => {
          expect(erase).toHaveBeenCalledOnce();
        });
        expect(lifecycle.state).toMatchObject({
          status: 'blocked',
          reason: 'profile-erased',
          cleanup: 'pending',
        });

        const selection = lifecycle.selectSubject(subject);
        expect(lifecycle.current()).toBeUndefined();
        expect(open).toHaveBeenCalledOnce();
        finishErase?.();
        await erasure;

        if (subject === 'account-e') {
          await expect(selection).resolves.toBeUndefined();
          expect(open).toHaveBeenCalledOnce();
          expect(lifecycle.state).toMatchObject({
            status: 'blocked',
            reason: 'profile-erased',
            cleanup: 'complete',
          });
        } else {
          const next = await selection;
          expect(next?.subject).toBe('account-f');
          expect(next?.storeName).not.toBe(previous?.storeName);
          expect(open).toHaveBeenCalledTimes(2);
          expect(lifecycle.state).toMatchObject({ status: 'ready', partition: next });
        }
        await expect(registry.read()).resolves.not.toContain('account-e');
      },
    );

    it('fences a same-profile selection queued before erasure starts', async () => {
      const { lifecycle, open } = createLifecycle();
      await lifecycle.selectSubject('account-e');

      const erasure = lifecycle.handleProfileErased('account-e');
      const selection = lifecycle.selectSubject('account-e');
      await erasure;

      await expect(selection).resolves.toBeUndefined();
      expect(open).toHaveBeenCalledOnce();
      expect(lifecycle.state).toMatchObject({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'complete',
      });
    });

    it.each(['account-e', 'account-f'])(
      'preserves a concurrent selection of %s when erasure fails',
      async (subject) => {
        const { lifecycle, open, erase, registry } = createLifecycle();
        await lifecycle.selectSubject('account-e');
        const error = new Error('disk unavailable');
        let failErase: ((cause: Error) => void) | undefined;
        erase.mockReturnValueOnce(
          new Promise<void>((_resolve, reject) => {
            failErase = reject;
          }),
        );
        const erasure = expect(lifecycle.handleProfileErased('account-e')).rejects.toBe(error);
        await vi.waitFor(() => {
          expect(erase).toHaveBeenCalledOnce();
        });

        const selection = lifecycle.selectSubject(subject);
        failErase?.(error);
        await erasure;

        if (subject === 'account-e') {
          await expect(selection).resolves.toBeUndefined();
          expect(open).toHaveBeenCalledOnce();
          expect(lifecycle.state).toEqual({
            status: 'blocked',
            reason: 'profile-erased',
            cleanup: 'failed',
            error,
          });
        } else {
          const next = await selection;
          expect(next?.subject).toBe('account-f');
          expect(open).toHaveBeenCalledTimes(2);
          expect(lifecycle.state).toMatchObject({ status: 'ready', partition: next });
        }
        expect((await registry.read())?.includes('account-e')).toBe(subject === 'account-e');
      },
    );

    it('opens a new profile after erasure and retains that profile for later cleanup', async () => {
      const { lifecycle, erase } = createLifecycle();
      const previous = await lifecycle.selectSubject('account-e');
      await lifecycle.handleProfileErased('account-e');

      const next = await lifecycle.selectSubject('account-f');

      expect(next?.subject).toBe('account-f');
      expect(next?.storeName).not.toBe(previous?.storeName);
      expect(lifecycle.current()).toBe(next);
      await lifecycle.clear();
      await lifecycle.handleProfileErased('account-f');
      expect(erase).toHaveBeenLastCalledWith({ subject: 'account-f', storeName: next?.storeName });
    });

    it.each(['ready', 'initializing'] as const)(
      'keeps the open partition when a signal names a previous subject while another is %s',
      async (phase) => {
        const { lifecycle, erase, close, open, registry } = createLifecycle();
        await lifecycle.selectSubject('account-e');
        await lifecycle.clear();
        const selection = lifecycle.selectSubject('account-f');
        if (phase === 'ready') await selection;

        await lifecycle.handleProfileErased('account-e');
        await lifecycle.handleSessionExpired('account-e');
        await lifecycle.blockIdentityMismatch('account-e', new PersistenceIdentityMismatchError());
        const next = await selection;

        expect(erase.mock.calls.map(([erased]) => erased.subject)).toEqual(['account-e']);
        expect(close).toHaveBeenCalledOnce();
        expect(open).toHaveBeenCalledTimes(2);
        expect(lifecycle.current()).toBe(next);
        expect(lifecycle.state).toMatchObject({ status: 'ready', partition: next });
        await expect(registry.read()).resolves.toContain('account-f');
      },
    );

    it('erases only the signalled subject after sign-out', async () => {
      const { lifecycle, erase } = createLifecycle();
      const previous = await lifecycle.selectSubject('account-e');
      await lifecycle.clear();

      await lifecycle.handleProfileErased('account-f');
      expect(erase).not.toHaveBeenCalled();
      await lifecycle.handleProfileErased('account-e');

      expect(erase).toHaveBeenCalledExactlyOnceWith({
        subject: 'account-e',
        storeName: previous?.storeName,
      });
    });

    it('finds an account in the registry after another one was opened and erased', async () => {
      const { lifecycle, erase, registry } = createLifecycle();
      await lifecycle.selectSubject('account-e');
      await lifecycle.clear();
      await lifecycle.selectSubject('account-f');
      await lifecycle.eraseActivePartition();

      await lifecycle.handleProfileErased('account-e');

      expect(erase.mock.calls.map(([{ subject }]) => subject)).toEqual(['account-f', 'account-e']);
      await expect(registry.read()).resolves.not.toContain('account-e');
    });

    it('erases a partition whose open hook finishes after expiry', async () => {
      const { lifecycle, close, open, erase } = createLifecycle();
      let finishOpen: (() => void) | undefined;
      open.mockImplementationOnce(async () => {
        await new Promise<void>((resolve) => {
          finishOpen = resolve;
        });
        return { close };
      });
      const selection = lifecycle.selectSubject('account-e');
      await vi.waitFor(() => {
        expect(open).toHaveBeenCalledOnce();
      });

      const erasure = lifecycle.handleProfileErased('account-e');
      finishOpen?.();

      await expect(selection).resolves.toBeUndefined();
      await erasure;
      expect(close).toHaveBeenCalledOnce();
      expect(erase.mock.calls[0]?.[0].subject).toBe('account-e');
      expect(lifecycle.state).toMatchObject({
        status: 'blocked',
        reason: 'profile-erased',
        cleanup: 'complete',
      });
    });
  });

  it('closes, deletes, and unregisters the active partition in order', async () => {
    const events: string[] = [];
    const registry = new InMemoryScopedPersistenceRegistryStore();
    const lifecycle = new ScopedPersistenceLifecycle({
      namespace: 'example',
      registry,
      digest,
      open: () =>
        Promise.resolve({
          close: () => {
            events.push('close');
            return Promise.resolve();
          },
        }),
      erase: ({ subject, storeName }) => {
        events.push(`erase:${subject}:${storeName}`);
        return Promise.resolve();
      },
      resetUserScopedState: () => {
        events.push('reset');
      },
    });
    const partition = await lifecycle.selectSubject('account-e');

    await expect(lifecycle.eraseActivePartition()).resolves.toBe(true);

    expect(events).toEqual([
      'reset',
      'close',
      'reset',
      `erase:account-e:${partition?.storeName ?? ''}`,
    ]);
    expect(lifecycle.current()).toBeUndefined();
    expect(lifecycle.state).toEqual({ status: 'signed-out' });
    await expect(registry.read()).resolves.toBe('{"version":1,"namespaces":[]}');
  });

  it('treats active-partition erasure without an active partition as a safe no-op', async () => {
    const erase = vi.fn(() => Promise.resolve());
    const lifecycle = new ScopedPersistenceLifecycle({
      namespace: 'example',
      registry: new InMemoryScopedPersistenceRegistryStore(),
      digest,
      open: () => Promise.resolve({ close: () => Promise.resolve() }),
      erase,
      resetUserScopedState: () => undefined,
    });

    await expect(lifecycle.eraseActivePartition()).resolves.toBe(false);
    expect(erase).not.toHaveBeenCalled();
    expect(lifecycle.state).toEqual({ status: 'signed-out' });
  });

  it('keeps registry ownership when physical partition deletion fails', async () => {
    const registry = new InMemoryScopedPersistenceRegistryStore();
    const lifecycle = new ScopedPersistenceLifecycle({
      namespace: 'example',
      registry,
      digest,
      open: () => Promise.resolve({ close: () => Promise.resolve() }),
      erase: () => Promise.reject(new Error('delete failed')),
      resetUserScopedState: () => undefined,
    });
    const partition = await lifecycle.selectSubject('account-e');

    await expect(lifecycle.eraseActivePartition()).rejects.toThrow('delete failed');
    await expect(
      resolveScopedStore({ namespace: 'example', subject: 'account-e', registry, digest }),
    ).resolves.toEqual({ storeName: partition?.storeName });
  });

  it('fails closed when registry removal encounters corrupt metadata', async () => {
    await expect(
      removeScopedPersistenceRegistryEntry({
        namespace: 'example',
        subject: 'account-e',
        registry: new InMemoryScopedPersistenceRegistryStore('{truncated'),
      }),
    ).rejects.toMatchObject({ code: 'persistence_registry_damaged' });
  });

  it('accepts a product resolver without weakening lifecycle ordering', async () => {
    const persistence = { close: vi.fn(() => Promise.resolve()) };
    const resolveStore = vi.fn(() => Promise.resolve({ storeName: 'product-account-e' }));
    const open = vi.fn(() => Promise.resolve(persistence));
    const lifecycle = new ScopedPersistenceLifecycle({
      namespace: 'example',
      registry: new InMemoryScopedPersistenceRegistryStore('{corrupt'),
      digest,
      resolveStore,
      open,
      resetUserScopedState: () => undefined,
    });

    await expect(lifecycle.selectSubject('account-e')).resolves.toMatchObject({
      storeName: 'product-account-e',
      persistence,
    });
    expect(resolveStore).toHaveBeenCalledWith('account-e');
    expect(open).toHaveBeenCalledWith({
      subject: 'account-e',
      storeName: 'product-account-e',
    });
  });

  it('does not publish a partition until open and hydration finish', async () => {
    let finishOpen: (() => void) | undefined;
    const opening = new Promise<void>((resolve) => {
      finishOpen = resolve;
    });
    const persistence = { close: vi.fn(() => Promise.resolve()) };
    const lifecycle = new ScopedPersistenceLifecycle({
      namespace: 'example',
      registry: new InMemoryScopedPersistenceRegistryStore(),
      digest,
      resetUserScopedState: () => undefined,
      open: async () => {
        await opening;
        return persistence;
      },
    });

    const selected = lifecycle.selectSubject('account-e');
    expect(lifecycle.state).toEqual({ status: 'initializing', subject: 'account-e' });
    expect(lifecycle.current()).toBeUndefined();
    await Promise.resolve();
    finishOpen?.();
    await expect(selected).resolves.toMatchObject({ subject: 'account-e', persistence });
    expect(lifecycle.state.status).toBe('ready');
  });

  it('closes and blocks on terminal session expiry without selecting another subject', async () => {
    const close = vi.fn(() => Promise.resolve());
    const open = vi.fn(() => Promise.resolve({ close }));
    const reset = vi.fn();
    const lifecycle = new ScopedPersistenceLifecycle({
      namespace: 'example',
      registry: new InMemoryScopedPersistenceRegistryStore(),
      digest,
      open,
      resetUserScopedState: reset,
    });
    await lifecycle.selectSubject('account-e');

    await lifecycle.handleSessionExpired('account-e');

    expect(close).toHaveBeenCalledOnce();
    expect(reset).toHaveBeenCalledTimes(2);
    expect(open).toHaveBeenCalledOnce();
    expect(lifecycle.current()).toBeUndefined();
    expect(lifecycle.state).toMatchObject({ status: 'blocked', reason: 'session-expired' });
  });

  it('serializes concurrent switches and only opens the latest requested subject', async () => {
    let finishClose: (() => void) | undefined;
    const closing = new Promise<void>((resolve) => {
      finishClose = resolve;
    });
    const events: string[] = [];
    let firstOpen = true;
    const lifecycle = new ScopedPersistenceLifecycle({
      namespace: 'example',
      registry: new InMemoryScopedPersistenceRegistryStore(),
      digest,
      open: ({ subject }) => {
        events.push(`open:${subject}`);
        const waitForClose = firstOpen;
        firstOpen = false;
        return Promise.resolve({
          close: async () => {
            events.push(`close:start:${subject}`);
            if (waitForClose) await closing;
            events.push(`close:end:${subject}`);
          },
        });
      },
      resetUserScopedState: () => {
        events.push('reset');
      },
    });
    await lifecycle.selectSubject('account-e');

    const selectF = lifecycle.selectSubject('account-f');
    await vi.waitFor(() => {
      expect(events).toContain('close:start:account-e');
    });
    const selectE = lifecycle.selectSubject('account-e');
    expect(lifecycle.current()).toBeUndefined();
    expect(lifecycle.state).toEqual({ status: 'initializing', subject: 'account-e' });
    expect(events).not.toContain('open:account-f');

    finishClose?.();
    await expect(selectF).resolves.toBeUndefined();
    await expect(selectE).resolves.toMatchObject({ subject: 'account-e' });
    expect(events).not.toContain('open:account-f');
    expect(events.indexOf('close:end:account-e')).toBeLessThan(
      events.lastIndexOf('open:account-e'),
    );
  });

  it('rechecks the exact server subject before adoption', async () => {
    const adopt = vi.fn(() => 'adopted');
    await expect(
      recheckServerSubjectBeforeSyncAdoption({
        partitionSubject: 'account-e',
        readServerSubject: () => Promise.resolve('account-e'),
        adopt,
      }),
    ).resolves.toBe('adopted');
    await expect(
      recheckServerSubjectBeforeSyncAdoption({
        partitionSubject: 'account-e',
        readServerSubject: () => Promise.resolve('account-f'),
        adopt,
      }),
    ).rejects.toMatchObject({ code: 'persistence_identity_mismatch' });
    expect(adopt).toHaveBeenCalledOnce();
  });
});
