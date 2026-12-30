import type { StoredRecord } from '@baukit/data-contracts';
import { openDexieStore } from '@baukit/data-contracts-dexie';
import { isRecord, isString } from '@baukit/type-guards';
import { Dexie } from 'dexie';
import { describe, expect, it, vi } from 'vitest';

import { createRequestQueueConformanceTests } from './requests-conformance.js';
import { countUnsentRequests, createRequestQueue } from './requests.js';

const LOCK_WAIT = { timeout: 10_000 };

describe('the request queue on real IndexedDB, Web Locks and BroadcastChannel', () => {
  const cases = createRequestQueueConformanceTests({
    createDevice: () => {
      const device = crypto.randomUUID();
      const nameOf = (partition: string) => `${device}-${partition}`;
      return Promise.resolve({
        open: (partition) => openDexieStore<StoredRecord>(nameOf(partition)),
        erase: (partition) => new Dexie(nameOf(partition)).delete(),
      });
    },
  });
  for (const testCase of cases) it(testCase.name, testCase.run);
});

interface Sent {
  readonly id: string;
  readonly key: string;
}

/** Answers what the tabs send, and holds back the answer to the first request. */
function startServer(partition: string) {
  const channel = new BroadcastChannel(`${partition}/server`);
  const sent: Sent[] = [];
  const seen = { started: 0, finished: 0 };
  channel.addEventListener('message', ({ data }: MessageEvent<unknown>) => {
    if (!isRecord(data)) return;
    if (data['started'] === true) seen.started += 1;
    if (data['finished'] === true) seen.finished += 1;
    if (!isString(data['sent']) || !isString(data['key'])) return;
    sent.push({ id: data['sent'], key: data['key'] });
    if (sent.length > 1) channel.postMessage({ answered: data['sent'] });
  });
  return {
    sent,
    seen,
    close: () => {
      channel.close();
    },
  };
}

function openTab(partition: string): HTMLIFrameElement {
  const tab = document.createElement('iframe');
  const page = new URL('./test-support/request-tab.ts', import.meta.url).href;
  tab.name = partition;
  tab.srcdoc = `<script type="module" src="${page}"></script>`;
  document.body.append(tab);
  return tab;
}

async function store(partition: string, texts: readonly string[]): Promise<string[]> {
  const storage = await openDexieStore<StoredRecord>(partition);
  const queue = createRequestQueue<{ note: string }>({
    storage,
    partition,
    account: { subject: 'account', tokenSubject: undefined },
    currentSubject: () => 'account',
    kinds: {
      note: {
        version: 1,
        repeatable: 'by-id',
        decode: (value) => (isString(value) ? value : undefined),
        send: () => Promise.resolve(),
      },
    },
    repeatForMs: 60_000,
  });
  const ids: string[] = [];
  for (const body of texts) ids.push(await queue.add({ kind: 'note', body }));
  await queue.close();
  await storage.close();
  return ids;
}

describe('two pages with one partition', () => {
  it('lets the second page take over when the first one disappears during a send', async () => {
    const partition = crypto.randomUUID();
    const [first = '', ...others] = await store(partition, ['one', 'two', 'three']);
    const server = startServer(partition);
    const closing = openTab(partition);
    await vi.waitFor(() => {
      expect(server.sent).toHaveLength(1);
    }, LOCK_WAIT);
    const staying = openTab(partition);
    await vi.waitFor(() => {
      expect(server.seen.started).toBe(2);
    }, LOCK_WAIT);
    expect(server.sent).toHaveLength(1);

    closing.remove();

    await vi.waitFor(() => {
      expect(server.seen.finished).toBe(1);
    }, LOCK_WAIT);
    expect(server.sent.map(({ id }) => id)).toEqual([first, first, ...others]);
    expect(server.sent[1]?.key).toBe(server.sent[0]?.key);
    staying.remove();
    const storage = await openDexieStore<StoredRecord>(partition);
    expect(await countUnsentRequests(storage)).toBe(0);
    await storage.close();
    server.close();
  });
});
