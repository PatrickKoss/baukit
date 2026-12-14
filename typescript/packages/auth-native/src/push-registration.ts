import { ignoreFailure } from '@baukit/async';

import { AccountCalls } from './account-calls.js';
import type { AccountSession } from './account-session.js';

export type PushPlatform = 'android' | 'ios';

export interface PushDeviceSource {
  readonly platform: PushPlatform;
  /** Asks for permission if needed. Resolves to `undefined` without one. */
  currentToken(): Promise<string | undefined>;
}

/** Remembers the registered token across app starts. */
export interface PushTokenStore {
  read(): Promise<string | null>;
  write(token: string): Promise<void>;
  clear(): Promise<void>;
}

export interface PushDeviceRegistration {
  readonly token: string;
  readonly platform: PushPlatform;
  /** Proves to the server that the same install moves its token to another account. */
  readonly installSecret: string;
  /** The token this device had registered before the platform replaced it. */
  readonly previousToken?: string;
}

/** The product's device routes, called with the access token of one account. */
export interface PushDeviceApi {
  register(device: PushDeviceRegistration): Promise<void>;
  unregister(token: string): Promise<void>;
}

export interface PushDeviceSignOff {
  readonly token: string;
  /** Proves to the server that the request comes from the install that registered the token. */
  readonly installSecret: string;
}

/** The server's sign-off route. It takes no access token and must reject when the request fails. */
export interface PushSignOffApi {
  signOff(device: PushDeviceSignOff): Promise<void>;
}

export interface PushRegistrationOptions {
  /** Absent on platforms without push. */
  readonly source?: PushDeviceSource;
  readonly tokens: PushTokenStore;
  readonly installSecret: () => Promise<string>;
}

/** Registers this device for one account at a time. The last account that registers wins. */
export class PushRegistration {
  readonly #calls = new AccountCalls();
  readonly #options: PushRegistrationOptions;

  public constructor(options: PushRegistrationOptions) {
    this.#options = options;
  }

  /** `api` must send `account`'s token. Does nothing without a push source or permission. */
  public async register(account: AccountSession, api: PushDeviceApi): Promise<void> {
    const { source } = this.#options;
    if (source === undefined) return;
    this.#calls.claim(account);
    const token = await source.currentToken();
    if (token === undefined) return;
    await this.#calls.run(account, () => this.#register(api, token, source.platform));
  }

  /**
   * Call it before the account signs out, because the request needs its token. Waits for a running
   * registration but not for the permission prompt. A failed request does not reject and keeps
   * the stored token, so `signOff` can remove the device later. Does nothing when another account
   * has registered since.
   */
  public unregister(account: AccountSession, api: PushDeviceApi): Promise<void> {
    return this.#calls.release(account, () => this.#unregister(api));
  }

  /**
   * Removes this device after its session ended and `unregister` failed or never ran. Call it when
   * the session expires, and at each app start that finds no session. A failed request does not
   * reject and keeps the stored token, so the next call tries again. Does nothing while the account
   * that registered last is signed in.
   */
  public signOff(api: PushSignOffApi): Promise<void> {
    return this.#calls.releaseEnded(async () => {
      await ignoreFailure(this.#signOff(api), 'the next app start signs the device off');
    });
  }

  async #register(api: PushDeviceApi, token: string, platform: PushPlatform): Promise<void> {
    const { tokens, installSecret } = this.#options;
    const previousToken = await tokens.read();
    await api.register({
      token,
      platform,
      installSecret: await installSecret(),
      ...(previousToken === null || previousToken === token ? {} : { previousToken }),
    });
    await tokens.write(token);
  }

  async #signOff(api: PushSignOffApi): Promise<void> {
    const { tokens, installSecret } = this.#options;
    const token = await tokens.read();
    if (token === null) return;
    await api.signOff({ token, installSecret: await installSecret() });
    await tokens.clear();
  }

  async #unregister(api: PushDeviceApi): Promise<void> {
    const { tokens } = this.#options;
    const token = await tokens.read();
    if (token === null) return;
    await ignoreFailure(
      api.unregister(token).then(() => tokens.clear()),
      'sign-out must not depend on the network, and signOff tries again',
    );
  }
}

export interface InstallSecretStorage {
  get(key: string): Promise<string | null>;
  set(key: string, value: string): Promise<void>;
}

/** Creates one random secret per install and keeps it under `key`. Pass a secure storage. */
export function storedInstallSecret(
  storage: InstallSecretStorage,
  key: string,
  randomUuid: () => string,
): () => Promise<string> {
  return async () => {
    const stored = await storage.get(key);
    if (stored !== null) return stored;
    const secret = `${randomUuid()}${randomUuid()}`.replaceAll('-', '');
    await storage.set(key, secret);
    return secret;
  };
}
