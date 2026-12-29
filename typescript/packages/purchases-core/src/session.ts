import { ignoreFailure } from '@baukit/async';

import type { EntitlementBackend, PlanReadOptions } from './entitlement.js';
import { PurchaseError } from './errors.js';
import { PurchaseFlow, type PurchaseFlowOptions } from './flow.js';
import type { PurchasesPort } from './port.js';

export type PurchaseSessionOptions = Omit<PurchaseFlowOptions, 'port' | 'backend'>;

/**
 * Keeps one `PurchaseFlow` on the account that started last. Pass each account's own
 * `EntitlementBackend`, whose requests only carry that account's token. The object identifies the
 * account, so create it once per sign-in.
 */
export class PurchaseSession {
  readonly flow: PurchaseFlow;
  #backend: EntitlementBackend | undefined;
  #starting: Promise<void> | undefined;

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
   * Pass `passNetworkHold: true` when a person pressed a button for it.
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
    if (this.#starting !== undefined && this.#backend === backend) return this.#starting;
    if (this.#backend !== undefined && this.#backend !== backend) {
      void ignoreFailure(this.flow.signOut(), 'the new account replaces the store user');
    }
    this.#backend = backend;
    const starting = this.#identify(backend, options).finally(() => {
      if (this.#starting === starting) this.#starting = undefined;
    });
    this.#starting = starting;
    return starting;
  }

  async #identify(backend: EntitlementBackend, options: PlanReadOptions): Promise<void> {
    const entitlement = await backend.refreshEntitlement(options);
    if (entitlement === null || this.#backend !== backend) return;
    await this.flow.identify(entitlement.suiteSubject);
    this.flow.adoptEntitlement(entitlement);
  }

  #requireBackend(): EntitlementBackend {
    if (this.#backend === undefined) throw new PurchaseError('not_identified');
    return this.#backend;
  }
}
