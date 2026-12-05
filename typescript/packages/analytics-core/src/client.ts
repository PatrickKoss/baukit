import { ignoreFailure } from '@baukit/async';
import {
  defaultUuidFactory,
  followsEventNameConvention,
  isNodeStyleTimeout,
  isUuid,
  defaultWarning,
  getTimeoutRuntime,
  inferDevelopmentMode,
  resolveClientLimits,
  storedConsentState,
  storedUuid,
  validateContext,
} from './runtime.js';
import {
  captureAllowed,
  DEFAULT_CONSENT_POLICY,
  globalPrivacyControlSource,
  parseConsentPolicy,
  type ConsentPolicy,
} from './privacy-signals.js';
import { scrubProperties, type ScrubberOptions } from './scrubber.js';
import {
  analyticsStorageKeys,
  GuardedStorage,
  InMemoryAnalyticsStorage,
  type AnalyticsStorageKeys,
} from './storage.js';
import { NoopTransport } from './transports.js';
import type {
  AliasEnvelope,
  AnalyticsClientOptions,
  AnalyticsContext,
  AnalyticsEnvelope,
  AnalyticsEvent,
  AnalyticsPort,
  ConsentState,
  EventAllowlist,
  IdentifyEnvelope,
  ResetEnvelope,
  SafeTraits,
  Transport,
  TransportFailure,
} from './types.js';

export { followsEventNameConvention };

export class AnalyticsClient<E extends AnalyticsEvent> implements AnalyticsPort<E> {
  readonly #context: AnalyticsContext;
  readonly #allowlist: EventAllowlist<E>;
  readonly #transport: Transport<E>;
  readonly #storage: GuardedStorage;
  readonly #storageKeys: AnalyticsStorageKeys;
  readonly #uuidFactory: () => string;
  readonly #scrubberOptions: ScrubberOptions;
  readonly #maxQueueSize: number;
  readonly #flushBatchSize: number;
  readonly #flushIntervalMs: number;
  readonly #maxRetries: number;
  readonly #retryDelayMs: number;
  readonly #development: boolean;
  readonly #now: () => Date;
  readonly #onWarning: (message: string) => void;
  readonly #onTransportFailure: ((failure: TransportFailure<E>) => void) | undefined;
  readonly #consentPolicy: ConsentPolicy;
  readonly #globalPrivacyControl: () => boolean;
  readonly #queue: AnalyticsEnvelope<E>[] = [];
  readonly #warnedEventNames = new Set<string>();
  #consent: ConsentState;
  #anonymousId: string;
  #userId: string | undefined;
  #aliasedUserId: string | undefined;
  /** The provider must reset its identity before the next queued envelope. */
  #resetOwed: boolean;
  #flushTimer: unknown;
  #immediateFlushScheduled = false;
  #activeFlush: Promise<void> | undefined;

  public constructor(options: AnalyticsClientOptions<E>) {
    this.#context = validateContext(options.context);
    this.#allowlist = options.allowlist;
    this.#transport = options.transport ?? new NoopTransport<E>();
    this.#storageKeys = analyticsStorageKeys(
      options.storageKeyPrefix ?? `@baukit/analytics-core:${this.#context.app}`,
    );
    this.#uuidFactory = options.uuidFactory ?? defaultUuidFactory;
    this.#scrubberOptions = {
      blockedKeys: [...(options.blockedKeys ?? [])],
      exactBlockedKeys: [...(options.exactBlockedKeys ?? [])],
    };
    const limits = resolveClientLimits(options);
    this.#maxQueueSize = limits.maxQueueSize;
    this.#flushBatchSize = limits.flushBatchSize;
    this.#flushIntervalMs = limits.flushIntervalMs;
    this.#maxRetries = limits.maxRetries;
    this.#retryDelayMs = limits.retryDelayMs;
    this.#development = options.development ?? inferDevelopmentMode();
    this.#now = options.now ?? (() => new Date());
    this.#onWarning = options.onWarning ?? defaultWarning;
    this.#storage = new GuardedStorage(
      options.storage ?? new InMemoryAnalyticsStorage(),
      (message) => {
        this.#warn(message);
      },
    );
    this.#onTransportFailure = options.onTransportFailure;
    this.#consentPolicy = parseConsentPolicy(options.consentPolicy ?? DEFAULT_CONSENT_POLICY);
    this.#globalPrivacyControl = globalPrivacyControlSource(options.globalPrivacyControl);

    this.#consent = storedConsentState(this.#storage.read(this.#storageKeys.consent));
    this.#anonymousId =
      storedUuid(this.#storage.read(this.#storageKeys.anonymousId)) ?? this.#generateAnonymousId();
    this.#storage.write(this.#storageKeys.anonymousId, this.#anonymousId);
    this.#userId = storedUuid(this.#storage.read(this.#storageKeys.userId));
    this.#aliasedUserId = storedUuid(this.#storage.read(this.#storageKeys.aliasedUserId));
    this.#resetOwed = this.#storage.read(this.#storageKeys.owedReset) !== undefined;
  }

  public get consent(): ConsentState {
    return this.#consent;
  }

  /** Whether capture runs now: consent or an exemption, and no Global Privacy Control opt-out. */
  public get captureAllowed(): boolean {
    return this.#hasConsent();
  }

  public get anonymousId(): string {
    return this.#anonymousId;
  }

  public get userId(): string | undefined {
    return this.#userId;
  }

  public get pendingCount(): number {
    return this.#queue.length;
  }

  public capture(event: E): void {
    if (!this.#hasConsent()) {
      return;
    }

    this.#warnAboutEventName(event.name);
    const allowedProperties = this.#allowedProperties(event);
    if (allowedProperties === undefined) {
      this.#warn(`Dropped undeclared analytics event "${event.name}".`);
      return;
    }

    const filtered: Record<string, unknown> = {};
    const source = event.properties as Readonly<Record<string, unknown>>;
    for (const propertyName of allowedProperties) {
      if (Object.prototype.hasOwnProperty.call(source, propertyName)) {
        filtered[propertyName] = source[propertyName];
      }
    }

    const envelope: AnalyticsEnvelope<E> = {
      type: 'capture',
      captured_at: this.#timestamp(),
      anonymous_id: this.#anonymousId,
      ...(this.#userId === undefined ? {} : { user_id: this.#userId }),
      event: {
        ...this.#context,
        name: event.name,
        properties: scrubProperties(filtered, this.#scrubberOptions),
      },
    };
    this.#enqueue(envelope);
  }

  public identify(userId: string, traits?: SafeTraits): void {
    if (!this.#hasConsent()) {
      return;
    }
    if (!isUuid(userId)) {
      this.#warn('Dropped analytics identify call because userId is not a UUID.');
      return;
    }
    if (this.#userId !== undefined && this.#userId !== userId) {
      this.#warn('Dropped analytics identify call for a different user; call reset() first.');
      return;
    }

    this.#userId = userId;
    this.#storage.write(this.#storageKeys.userId, userId);
    const scrubbedTraits =
      traits === undefined ? undefined : scrubProperties(traits, this.#scrubberOptions);
    const envelope: IdentifyEnvelope = {
      type: 'identify',
      captured_at: this.#timestamp(),
      anonymous_id: this.#anonymousId,
      user_id: userId,
      ...(scrubbedTraits === undefined ? {} : { traits: scrubbedTraits }),
    };
    this.#enqueue(envelope);
  }

  public alias(anonymousId: string, userId: string): void {
    if (!this.#hasConsent()) {
      return;
    }
    if (!isUuid(anonymousId) || anonymousId !== this.#anonymousId) {
      this.#warn('Dropped analytics alias call because anonymousId is not the current UUID.');
      return;
    }
    if (!isUuid(userId) || this.#userId !== userId) {
      this.#warn('Dropped analytics alias call; identify() must first set the same UUID userId.');
      return;
    }
    if (this.#aliasedUserId !== undefined) {
      this.#warn('Dropped repeated analytics alias call for the current anonymous identity.');
      return;
    }

    this.#aliasedUserId = userId;
    this.#storage.write(this.#storageKeys.aliasedUserId, userId);
    const envelope: AliasEnvelope = {
      type: 'alias',
      captured_at: this.#timestamp(),
      anonymous_id: anonymousId,
      user_id: userId,
    };
    this.#enqueue(envelope);
  }

  public reset(): void {
    const previousAnonymousId = this.#anonymousId;
    const previousUserId = this.#userId;
    const nextAnonymousId = this.#generateAnonymousId(previousAnonymousId);

    this.#storage.write(this.#storageKeys.owedReset, 'true');
    if (this.#hasConsent()) {
      const envelope: ResetEnvelope = {
        type: 'reset',
        captured_at: this.#timestamp(),
        previous_anonymous_id: previousAnonymousId,
        ...(previousUserId === undefined ? {} : { previous_user_id: previousUserId }),
      };
      this.#enqueue(envelope);
    } else {
      this.#queue.length = 0;
      this.#resetOwed = true;
    }

    this.#anonymousId = nextAnonymousId;
    this.#userId = undefined;
    this.#aliasedUserId = undefined;
    this.#storage.write(this.#storageKeys.anonymousId, nextAnonymousId);
    this.#storage.remove(this.#storageKeys.userId);
    this.#storage.remove(this.#storageKeys.aliasedUserId);
  }

  public setConsent(value: ConsentState): void {
    const transitionedToDenied = this.#consent !== 'denied' && value === 'denied';
    this.#consent = value;
    this.#storage.write(this.#storageKeys.consent, value);
    if (value !== 'granted') {
      this.#resetOwed ||= this.#queue.some(isReset);
      this.#queue.length = 0;
      this.#clearFlushTimer();
    }
    if (transitionedToDenied) {
      this.#clearTransportPending();
    }
  }

  /** Flushes accepted commands and always resolves, including on transport failure. */
  public flush(): Promise<void> {
    if (this.#activeFlush !== undefined) {
      return this.#activeFlush;
    }
    this.#clearFlushTimer();
    const operation = this.#drainQueue().finally(() => {
      if (this.#activeFlush === operation) {
        this.#activeFlush = undefined;
      }
      if (this.#queue.length > 0 && this.#hasConsent()) {
        this.#armFlushTimer();
      }
    });
    this.#activeFlush = operation;
    return operation;
  }

  /** Stops the interval timer after a best-effort flush. */
  public async dispose(): Promise<void> {
    this.#clearFlushTimer();
    await this.flush();
    this.#clearFlushTimer();
  }

  #allowedProperties(event: E): readonly string[] | undefined {
    const allowlist = this.#allowlist as Readonly<Record<string, readonly string[] | undefined>>;
    return allowlist[event.name];
  }

  #enqueue(envelope: AnalyticsEnvelope<E>): void {
    if (!this.#hasConsent()) {
      return;
    }
    if (this.#queue.length === this.#maxQueueSize) {
      const dropped = this.#queue.shift();
      this.#resetOwed ||= dropped?.type === 'reset';
    }
    this.#queue.push(envelope);

    if (this.#queue.length >= this.#flushBatchSize) {
      this.#requestImmediateFlush();
    } else {
      this.#armFlushTimer();
    }
  }

  #requestImmediateFlush(): void {
    if (this.#immediateFlushScheduled) {
      return;
    }
    this.#immediateFlushScheduled = true;
    const flushed = Promise.resolve().then(() => {
      this.#immediateFlushScheduled = false;
      return this.flush();
    });
    void ignoreFailure(flushed, 'flush reports its own failures');
  }

  #armFlushTimer(): void {
    if (this.#flushTimer !== undefined || this.#queue.length === 0) {
      return;
    }
    const timers = getTimeoutRuntime();
    this.#flushTimer = timers.setTimeout(() => {
      this.#flushTimer = undefined;
      void this.flush();
    }, this.#flushIntervalMs);
    if (isNodeStyleTimeout(this.#flushTimer)) {
      this.#flushTimer.unref();
    }
  }

  #clearFlushTimer(): void {
    if (this.#flushTimer === undefined) {
      return;
    }
    getTimeoutRuntime().clearTimeout(this.#flushTimer);
    this.#flushTimer = undefined;
  }

  #clearTransportPending(): void {
    try {
      const operation = this.#transport.clearPending?.();
      if (operation !== undefined) {
        void Promise.resolve(operation).catch((error: unknown) => {
          this.#reportTransportFailure({ error, envelopes: [], attempts: 0 });
        });
      }
    } catch (error: unknown) {
      this.#reportTransportFailure({ error, envelopes: [], attempts: 0 });
    }
  }

  async #drainQueue(): Promise<void> {
    try {
      while (this.#queue.length > 0 && this.#hasConsent()) {
        const batch = this.#nextBatch();
        const { lastError, attempts } = await this.#sendWithRetries(batch);
        if (lastError !== undefined) {
          this.#reportTransportFailure({ error: lastError, envelopes: batch, attempts });
        }
        const delivered = lastError === undefined && attempts > 0;
        if (batch.some(isReset) && !this.#settleReset(delivered)) {
          return;
        }
      }
    } catch (error: unknown) {
      this.#reportTransportFailure({ error, envelopes: [], attempts: 0 });
    }
  }

  /** A reset travels alone, so a retry repeats no event. */
  #nextBatch(): AnalyticsEnvelope<E>[] {
    if (this.#resetOwed) {
      this.#resetOwed = false;
      return [
        {
          type: 'reset',
          captured_at: this.#timestamp(),
          previous_anonymous_id: this.#anonymousId,
        },
      ];
    }
    const resetIndex = this.#queue.slice(0, this.#flushBatchSize).findIndex(isReset);
    const size = resetIndex === -1 ? this.#flushBatchSize : Math.max(resetIndex, 1);
    return this.#queue.splice(0, size);
  }

  #settleReset(delivered: boolean): boolean {
    this.#resetOwed ||= !delivered;
    if (!this.#resetOwed && !this.#queue.some(isReset)) {
      this.#storage.remove(this.#storageKeys.owedReset);
    }
    return delivered;
  }

  async #sendWithRetries(
    batch: AnalyticsEnvelope<E>[],
  ): Promise<{ lastError: unknown; attempts: number }> {
    let lastError: unknown;
    let attempts = 0;
    while (attempts <= this.#maxRetries && this.#hasConsent()) {
      attempts += 1;
      try {
        await this.#transport.send(batch);
        return { lastError: undefined, attempts };
      } catch (error: unknown) {
        lastError = error;
        if (attempts <= this.#maxRetries && this.#hasConsent()) {
          await this.#retryDelay(attempts);
        }
      }
    }
    return { lastError, attempts };
  }

  #hasConsent(): boolean {
    return captureAllowed(
      this.#consent === 'granted',
      this.#consentPolicy,
      this.#globalPrivacyControl(),
    );
  }

  async #retryDelay(attempt: number): Promise<void> {
    const delay = this.#retryDelayMs * 2 ** (attempt - 1);
    if (delay === 0) {
      await Promise.resolve();
      return;
    }
    await new Promise<void>((resolve) => {
      getTimeoutRuntime().setTimeout(resolve, delay);
    });
  }

  #reportTransportFailure(failure: TransportFailure<E>): void {
    try {
      this.#onTransportFailure?.(failure);
    } catch {
      // Diagnostics are never allowed to affect application behavior.
    }
  }

  #timestamp(): string {
    try {
      return this.#now().toISOString();
    } catch {
      return new Date().toISOString();
    }
  }

  #generateAnonymousId(previous?: string): string {
    for (let attempt = 0; attempt < 3; attempt += 1) {
      const candidate = this.#uuidFactory();
      if (isUuid(candidate) && candidate !== previous) {
        return candidate;
      }
    }
    throw new Error('uuidFactory must return a fresh UUID');
  }

  #warnAboutEventName(name: string): void {
    if (
      !this.#development ||
      this.#warnedEventNames.has(name) ||
      followsEventNameConvention(name)
    ) {
      return;
    }
    this.#warnedEventNames.add(name);
    this.#warn(
      `Analytics event "${name}" does not appear to use the past-tense snake_case convention.`,
    );
  }

  #warn(message: string): void {
    try {
      this.#onWarning(message);
    } catch {
      // Warnings are advisory and never alter analytics behavior.
    }
  }
}

function isReset(envelope: AnalyticsEnvelope): boolean {
  return envelope.type === 'reset';
}
