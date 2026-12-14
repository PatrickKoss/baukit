import { ignoreFailure } from './background.js';

/** Starts `call` once every earlier call has settled. The result is the call's own. */
export type CallQueue = <T>(call: () => Promise<T>) => Promise<T>;

/** Runs calls one at a time in the order they were requested. A failed call does not stop the next. */
export function createCallQueue(): CallQueue {
  let previous: Promise<unknown> = Promise.resolve();
  return (call) => {
    const result = previous.then(call);
    previous = ignoreFailure(result, 'the caller gets it, and later calls still run');
    return result;
  };
}
