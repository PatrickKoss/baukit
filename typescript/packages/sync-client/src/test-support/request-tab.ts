import type { StoredRecord } from '@baukit/data-contracts';
import { openDexieStore } from '@baukit/data-contracts-dexie';
import { isRecord } from '@baukit/type-guards';

import { createRequestQueue } from '../requests.js';

/** The page of one tab. `name` of its window is the partition. It sends to the test, which is the server. */
const partition = window.name;
const server = new BroadcastChannel(`${partition}/server`);

function answerFor(id: string): Promise<void> {
  return new Promise((resolve) => {
    const listen = ({ data }: MessageEvent<unknown>) => {
      if (!isRecord(data) || data['answered'] !== id) return;
      server.removeEventListener('message', listen);
      resolve();
    };
    server.addEventListener('message', listen);
  });
}

const queue = createRequestQueue<{ note: string }>({
  storage: await openDexieStore<StoredRecord>(partition),
  partition,
  account: { subject: 'account', tokenSubject: undefined },
  currentSubject: () => 'account',
  kinds: {
    note: {
      version: 1,
      repeatable: 'by-id',
      decode: (value) => (typeof value === 'string' ? value : undefined),
      send: ({ id }, { key }) => {
        const answer = answerFor(id);
        server.postMessage({ sent: id, key });
        return answer;
      },
    },
  },
  repeatForMs: 60_000,
});

server.postMessage({ started: true });
await queue.run();
server.postMessage({ finished: true });
