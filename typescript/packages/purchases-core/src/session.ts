import { ignoreFailure } from '@baukit/async';

import type { EntitlementBackend, PlanReadOptions } from './entitlement.js';
import { PurchaseError } from './errors.js';
import { PurchaseFlow, type PurchaseFlowOptions } from './flow.js';
import type { PurchasesPort } from './port.js';

export type PurchaseSessionOptions = Omit<PurchaseFlowOptions, 'port' | 'backend'>;

interface RunningStart {
  /** A person waits for this start, so it does not end in a held request. */
  pressed: boolean;
  finished: Promise<void>;
}

/** The `ApiUnavailableError` of `@baukit/api-runtime`, which rejects without sending a request. */
function isHeld(error: unknown): boolean {
  return error instanceof Error && 'kind' in error && error.kind === 'unavailable';
}

/**
 * Keeps one `PurchaseFlow` on the account that started last. Pass each account's own
 * `EntitlementBackend`, whose requests only carry that account's token. The object identifies the
 * account, so create it once per sign-in.
 */
export class PurchaseSession {
  readonly flow: PurchaseFlow;
  #backend: EntitlementBackend | undefined;
  #starting: RunningStart | undefined;

  constructor(port: PurchasesPort, options: PurchaseSessionOptions = {}) {
    this.flow = new PurchaseFlow({
      ...options,
      port,
      backend: {
        refreshEntitlement: (request) => this.#requireBackend().refreshEntitlement(request),
        creditBalance: async (request) =>
          (await this.#requireBackend().creditBalance?.(request)) ?? null,
      },
    });
  }

  /**
   * Reads the account's entitlement and identifies the store user with its suite subject. A start
   * that another account or `end` replaces never reaches the store. Calls for the same backend
   * share a running start. A backend without a suite identity leaves the store signed out.
   */
  start(backend: EntitlementBackend): Promise<void> {
    return this.#start(backend, {});
  }

  /** Signs the store out. Does nothing when another account has started since. */
  async end(backend: EntitlementBackend): Promise<void> {
    if (this.#backend !== undefined && this.#backend !== backend) return;
    this.#backend = undefined;
    await this.flow.signOut();
  }

  /**
   * Reads entitlement and credit balance again, or repeats a start that did not identify anyone.
   * Pass `passNetworkHold: true` when a person pressed a button for it. A press during a running
   * start shares it, and the start asks once more when the network hold rejected its request.
   */
  async refresh(options: PlanReadOptions = {}): Promise<void> {
    const backend = this.#backend;
    if (backend === undefined) return;
    if (this.flow.getState().suiteSubject === null) {
      await this.#start(backend, options);
      return;
    }
    await this.flow.refreshEntitlement(options);
    if (backend.creditBalance !== undefined) await this.flow.refreshCreditBalance(options);
  }

  #start(backend: EntitlementBackend, options: PlanReadOptions): Promise<void> {
    const pressed = options.passNetworkHold === true;
    if (this.#starting !== undefined && this.#backend === backend) {
      this.#starting.pressed ||= pressed;
      return this.#starting.finished;
    }
    if (this.#backend !== undefined && this.#backend !== backend) {
      void ignoreFailure(this.flow.signOut(), 'the new account replaces the store user');
    }
    this.#backend = backend;
    const start: RunningStart = { pressed, finished: Promise.resolve() };
    this.#starting = start;
    start.finished = this.#identify(backend, options, start).finally(() => {
      if (this.#starting === start) this.#starting = undefined;
    });
    return start.finished;
  }

  async #identify(
    backend: EntitlementBackend,
    options: PlanReadOptions,
    start: RunningStart,
  ): Promise<void> {
    const entitlement = await backend.refreshEntitlement(options).catch((error: unknown) => {
      const pressedLater = start.pressed && options.passNetworkHold !== true;
      if (!pressedLater || !isHeld(error) || this.#starting !== start) throw error;
      return backend.refreshEntitlement({ passNetworkHold: true });
    });
    if (entitlement === null || this.#backend !== backend) return;
    await this.flow.identify(entitlement.suiteSubject);
    this.flow.adoptEntitlement(entitlement);
  }

  #requireBackend(): EntitlementBackend {
    if (this.#backend === undefined) throw new PurchaseError('not_identified');
    return this.#backend;
  }
}
