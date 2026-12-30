import { ignoreFailure } from '@baukit/async';

import { PersistenceRegistryDamagedError, requiredIdentityPart } from './identity-error.js';
import {
  deriveScopedStoreName,
  listScopedPersistenceRegistryEntries,
  recordScopedPersistenceErasure,
  removeScopedPersistenceRegistryEntry,
  resolveScopedStore,
  type ScopedPersistenceDigest,
  type ScopedPersistenceRegistryStore,
  type ScopedPersistenceResolver,
} from './identity.js';
import type { ProfileErasureMarkerStore, ProfileErasureStage } from './erasure-marker.js';
import { erasureFailure } from './erasure-errors.js';
import {
  ownerOfAccount,
  recordClosedRefusals,
  recordOwnerErasure,
  recordOwnerReport,
  recordPartitionUse,
  type OwnerErasure,
  type PartitionOwner,
  type RefusedOwner,
} from './partition-owner.js';
import {
  isMissingAfterRepair,
  markAsideDropped,
  parseRegistry,
  restoreRegistryEntry,
  withRegistryLock,
  type RegistryEntry,
} from './registry-document.js';
import { repairDamagedRegistry, type DamagedRegistryRepair } from './registry-repair.js';
import { limited } from './storage-limit.js';
import type {
  ErasedProfile,
  OpenScopedPersistenceContext,
  TokenAccount,
} from './scoped-lifecycle-contracts.js';

interface PartitionRegistryOptions {
  readonly namespace: string;
  readonly registry: ScopedPersistenceRegistryStore;
  readonly digest?: ScopedPersistenceDigest;
  readonly erasureMarker?: ProfileErasureMarkerStore;
  readonly resolveStore?: ScopedPersistenceResolver;
  readonly repairDamagedRegistry?: DamagedRegistryRepair;
  readonly now?: () => number;
  /** The account whose partition is open or opens now. */
  readonly signedInSubject: () => string | undefined;
}

interface FoundPartition {
  readonly partition?: OpenScopedPersistenceContext;
  readonly registryError?: Error;
}

/** The registry entries of one namespace. Every call rejects when the storage does not answer in time. */
export class PartitionRegistry {
  /** Reports with a profile ID whose partition was selected or could not be marked. */
  private readonly unmarked = new Set<ErasedProfile>();
  private readonly confirmed = new Map<string, PartitionOwner>();
  private confirming: Promise<unknown> = Promise.resolve();

  private readonly options: PartitionRegistryOptions;

  public constructor(options: PartitionRegistryOptions) {
    const { namespace, registry, repairDamagedRegistry: repair, signedInSubject } = options;
    this.options = options;
    if (repair === undefined) return;
    if (options.resolveStore !== undefined) {
      throw new TypeError('repairDamagedRegistry requires derived store names, not resolveStore.');
    }
    const signedIn = async () => {
      const subject = signedInSubject();
      return subject === undefined ? undefined : this.derivedEntry(subject);
    };
    const { report } = repair;
    this.options = {
      ...options,
      registry: repairDamagedRegistry(registry, {
        namespace,
        signedIn,
        report,
        ...(options.now === undefined ? {} : { now: options.now }),
      }),
    };
  }

  private async derivedEntry(subject: string, refused?: PartitionOwner): Promise<RegistryEntry> {
    const { namespace, digest } = this.options;
    const storeName = await deriveScopedStoreName(namespace, subject, digest);
    const owner = this.confirmed.get(subject) ?? refused;
    return { subject, storeName, ...(owner === undefined ? {} : { owner }) };
  }

  /**
   * After a repair, an account that is not in the registry can still have a partition. Gives it an entry before
   * its deletion, so the deletion finds the data and a later start can finish it. Returns whether it did.
   * Callers mark a listed account first, because the mark must not wait for the digest of the store name.
   */
  private async restore(subject: string, refused?: PartitionOwner): Promise<boolean> {
    const { namespace, registry, repairDamagedRegistry: repair } = this.options;
    if (repair === undefined) return false;
    if (!(await limited(isMissingAfterRepair(registry, namespace, subject)))) return false;
    const entry = await this.derivedEntry(subject, refused);
    await limited(restoreRegistryEntry(registry, namespace, entry));
    return true;
  }

  /** The store of a subject that signs in. Gives it an entry, or asks the product's resolver. */
  public async resolve(subject: string): Promise<OpenScopedPersistenceContext> {
    const { resolveStore } = this.options;
    const { storeName } =
      resolveStore === undefined
        ? await resolveScopedStore({ ...this.options, subject })
        : await resolveStore(subject);
    requiredIdentityPart(storeName, 'Resolved persistence store name');
    return { subject, storeName };
  }

  public entries(): ReturnType<typeof listScopedPersistenceRegistryEntries> {
    return limited(listScopedPersistenceRegistryEntries(this.options));
  }

  /**
   * The partition of an erased subject that this process has not opened, or nothing without one. When the
   * registry cannot be read, `partition` has the derived name, so its data can still go.
   */
  public async findErased(subject: string): Promise<FoundPartition> {
    const { namespace, digest, resolveStore } = this.options;
    if (resolveStore !== undefined) {
      const { storeName } = await limited(Promise.resolve(resolveStore(subject)));
      requiredIdentityPart(storeName, 'Resolved persistence store name');
      return { partition: { subject, storeName } };
    }
    try {
      await this.restore(subject);
      const entry = (await this.entries()).find((candidate) => candidate.subject === subject);
      return entry === undefined ? {} : { partition: { subject, storeName: entry.storeName } };
    } catch (cause) {
      const storeName = await deriveScopedStoreName(namespace, subject, digest);
      return { partition: { subject, storeName }, registryError: erasureFailure(cause) };
    }
  }

  /** Whether the server confirmed the deletion of the account. */
  public async isMarkedErased(subject: string): Promise<boolean> {
    return (await this.stageOf(subject)) === 'confirmed';
  }

  private async stageOf(subject: string): Promise<ProfileErasureStage | undefined> {
    return limited(this.options.erasureMarker?.stageOf(subject) ?? Promise.resolve(undefined));
  }

  /** The partitions of accounts whose deletion was asked for and never answered. */
  public async unansweredErasures(): Promise<readonly OpenScopedPersistenceContext[]> {
    if (this.options.erasureMarker === undefined) return [];
    const asked = (await this.entries()).map(async ({ subject, storeName, erasing }) => {
      const isAsked = erasing !== true && (await this.stageOf(subject)) === 'asked';
      return isAsked ? [{ subject, storeName }] : [];
    });
    return (await Promise.all(asked)).flat();
  }

  /** Drops the mark of a deletion that never reached the server. */
  public async dropUnanswered(subject: string): Promise<void> {
    if ((await this.stageOf(subject)) !== 'asked') return;
    await limited(this.options.erasureMarker?.clear(subject) ?? Promise.resolve());
  }

  /**
   * Names an account with a confirmed erasure marker as erased in the registry too, and returns whether it has one.
   * An unreadable marker returns `undefined`. That stops no deletion, but nobody may open the partition.
   */
  public async copyMarker(subject: string): Promise<boolean | undefined> {
    const marked = await ignoreFailure(
      this.isMarkedErased(subject),
      'the next account that opens this partition reads the marker again',
    );
    if (marked === true) {
      await ignoreFailure(
        this.markErased(subject),
        'the erasure marker already names this partition',
      );
    }
    return marked;
  }

  /** The partitions whose deletion began and did not finish. */
  public async unfinishedErasures(): Promise<Map<string, OpenScopedPersistenceContext>> {
    const unfinished = new Map<string, OpenScopedPersistenceContext>();
    for (const { subject, storeName, erasing } of await this.entries()) {
      if (erasing === true || (await this.isMarkedErased(subject))) {
        unfinished.set(subject, { subject, storeName });
      }
    }
    return unfinished;
  }

  /**
   * Records the use that starts now. Returns whether an earlier report said that the profile is erased.
   * The partition is marked then, and nobody may open it.
   */
  public async recordOpening(
    subject: string,
    usedAt: number,
    account?: TokenAccount,
  ): Promise<boolean> {
    const use = { subject, usedAt, account, isOpening: true };
    const found = await this.record(use);
    if (found !== 'missing' || this.options.resolveStore !== undefined) return found === 'erased';
    await resolveScopedStore({ ...this.options, subject });
    return (await this.record(use)) === 'erased';
  }

  public async recordUse(subject: string, usedAt: number, account?: TokenAccount): Promise<void> {
    await this.record({ subject, usedAt, account, isOpening: false });
  }

  private async record({
    account,
    ...use
  }: {
    readonly subject: string;
    readonly usedAt: number;
    readonly account: TokenAccount | undefined;
    readonly isOpening: boolean;
  }): ReturnType<typeof recordPartitionUse> {
    const owner = await this.confirm(use.subject, account);
    const reports = await this.reportsOf(use.subject);
    const { confirmed } = this;
    const found = await ignoreFailure(
      limited(recordPartitionUse({ ...this.options, ...use, owner, confirmed, reports })),
      'an old or missing time only delays the purge, and a missing owner only keeps a partition',
    );
    return found ?? 'recorded';
  }

  /** Remembers a token at the call that names it, so that a report after it knows the token. */
  public remember(subject: string, account: TokenAccount): void {
    this.confirming = Promise.all([this.confirming, this.confirm(subject, account)]);
  }

  /** Remembers a token that confirmed the open partition, and stores it when a report waits. */
  public async confirmOpen(subject: string, usedAt: number, account: TokenAccount): Promise<void> {
    await this.confirm(subject, account);
    if ((await this.reportsOf(subject)).length > 0) await this.recordUse(subject, usedAt, account);
  }

  private async confirm(
    subject: string,
    account: TokenAccount | undefined,
  ): Promise<PartitionOwner | undefined> {
    const owner = await ownerOfAccount(account, this.options);
    const known = this.confirmed.get(subject);
    const isOlder =
      known?.id === owner?.id && (known?.tokenIssuedAt ?? 0) > (owner?.tokenIssuedAt ?? 0);
    if (owner !== undefined && !isOlder) this.confirmed.set(subject, owner);
    return owner;
  }

  private async reportsOf(subject: string): Promise<readonly RefusedOwner[]> {
    const reports: RefusedOwner[] = [];
    for (const { account, profileId } of this.unmarked) {
      if (profileId !== subject) continue;
      const owner = await ownerOfAccount(account, this.options);
      if (owner !== undefined) reports.push({ owner, profileId });
    }
    return reports;
  }

  /** Marks a listed account at the call, before a running transition ends. */
  public reportErased(subject: string): Promise<void> {
    return limited(recordScopedPersistenceErasure({ ...this.options, subject }));
  }

  /** Marks the account as part of its deletion. Callers serialize it, because it can add an entry. */
  public async markErased(subject: string): Promise<void> {
    await this.reportErased(subject);
    if (await this.restore(subject)) await this.reportErased(subject);
  }

  /** Stores a report at its call. Returns the subjects that it proves erased. */
  public async reportAccountErased(
    { account, profileId }: ErasedProfile,
    isSelected: (subject: string) => boolean,
  ): Promise<readonly string[]> {
    const { confirming, confirmed } = this;
    const owner = await ownerOfAccount(account, this.options);
    await confirming;
    if (owner === undefined) return [];
    const refused = { owner, profileId };
    return limited(recordOwnerReport({ ...this.options, refused, confirmed, isSelected }));
  }

  /** Marks and returns the partitions of the account that are not selected. */
  public async markAccountErased(
    erased: ErasedProfile,
    isSelected: (subject: string) => boolean,
  ): Promise<Omit<OwnerErasure, 'isSelected'>> {
    const { account, profileId } = erased;
    const owner = await ownerOfAccount(account, this.options);
    if (owner === undefined) return { outcome: 'not-found', erased: [] };
    if (profileId !== undefined) {
      this.unmarked.add(erased);
    }
    const refused = { owner, profileId };
    const { confirmed } = this;
    const record = () =>
      limited(recordOwnerErasure({ ...this.options, refused, confirmed, isSelected }));
    const found = await record();
    const isRestored = profileId !== undefined && (await this.restore(profileId, owner));
    const marked = isRestored ? await record() : found;
    if (profileId === undefined) return marked;
    if (!(marked.isSelected ?? isSelected(profileId))) this.unmarked.delete(erased);
    else if (marked.isSelected === undefined) return { ...marked, outcome: 'waits-for-close' };
    return marked;
  }

  /**
   * Marks and returns the partitions that `markAccountErased` had to leave and that are closed now, also
   * those of an earlier process. One that cannot be marked stays for the next call.
   */
  public async markClosed(
    isSelected: (subject: string) => boolean,
  ): Promise<readonly OpenScopedPersistenceContext[]> {
    const closed = [...this.unmarked].filter(
      ({ profileId }) => profileId !== undefined && !isSelected(profileId),
    );
    const marked = closed.map((erased) =>
      ignoreFailure(this.markAccountErased(erased, isSelected), 'the next transition tries again'),
    );
    const reported = (await Promise.all(marked)).flatMap((result) => result?.erased ?? []);
    const { confirmed } = this;
    const recorded = await ignoreFailure(
      limited(recordClosedRefusals({ ...this.options, confirmed, isSelected })),
      'the entry keeps the report, and the next transition tries again',
    );
    return [...reported, ...(recorded ?? [])];
  }

  /** Forgets a partition whose data is deleted. Returns the error that kept the marker or the entry. */
  public async removeErased(subject: string): Promise<Error | undefined> {
    try {
      const { erasureMarker } = this.options;
      if (erasureMarker !== undefined) await limited(erasureMarker.clear(subject));
      await limited(removeScopedPersistenceRegistryEntry({ ...this.options, subject }));
      this.confirmed.delete(subject);
    } catch (cause) {
      return erasureFailure(cause);
    }
    await this.dropDamagedCopy();
    return undefined;
  }

  /** Deletes the damaged copy written by `setAside`, if the store supports it. */
  public async dropDamagedCopy(): Promise<void> {
    const { registry } = this.options;
    if (registry.dropAside === undefined) return;
    const dropAside = registry.dropAside.bind(registry);
    await this.tryDropAside(async () => {
      await limited(dropAside());
      await ignoreFailure(limited(markAsideDropped(registry)), 'the damaged copy is already gone');
    });
  }

  /** Deletes the damaged copy when it is older than `unusedForMs` or has no recorded replacement time. */
  public async dropExpiredDamagedCopy(now: number, unusedForMs: number): Promise<void> {
    const { registry } = this.options;
    if (registry.dropAside === undefined) return;
    const dropAside = registry.dropAside.bind(registry);
    await this.tryDropAside(async () => {
      const document = parseRegistry(await limited(registry.read()));
      if (document.rebuilt !== true || document.asideDropped === true) return;
      if (typeof document.rebuiltAt === 'number' && now - document.rebuiltAt < unusedForMs) return;
      await limited(dropAside());
      await ignoreFailure(limited(markAsideDropped(registry)), 'the damaged copy is already gone');
    });
  }

  private async tryDropAside(operation: () => Promise<void>): Promise<void> {
    try {
      await withRegistryLock(this.options.registry, operation);
    } catch (cause) {
      const report = this.options.repairDamagedRegistry?.report;
      if (report === undefined) return;
      const error = new PersistenceRegistryDamagedError(
        'The damaged copy of the list of accounts could not be deleted.',
        { cause },
      );
      void ignoreFailure(
        Promise.resolve().then(() => {
          report(error);
        }),
        'the caller succeeds whether or not the report arrives',
      );
    }
  }
}
