import { InMemoryStore } from '@baukit/data-contracts';
import {
  createRequestQueueConformanceTests,
  type RequestQueueConformanceAdapter,
} from '@baukit/sync-client/requests/conformance';

const store = new InMemoryStore();
const adapter: RequestQueueConformanceAdapter = {
  createDevice: () =>
    Promise.resolve({ open: () => Promise.resolve(store), erase: () => Promise.resolve() }),
};
const names: readonly string[] = createRequestQueueConformanceTests(adapter).map(
  ({ name }) => name,
);

export { names };
