import {
  compareHybridLogicalTimestamps,
  decodeHybridLogicalTimestamp,
  encodeHybridLogicalTimestamp,
  HybridLogicalClock,
  HybridLogicalClockError,
  HLC_COUNTERS_PER_MILLISECOND,
  HLC_STORAGE_KEY,
  MAX_HLC_TIMESTAMP,
  type HlcPhysicalClock,
  type HlcStorage,
  type HybridLogicalClockErrorCode,
  type HybridLogicalClockState,
} from '@baukit/sync-client/hlc';
import { HybridLogicalClock as RootHybridLogicalClock } from '@baukit/sync-client';

declare const storage: HlcStorage;
type LegacyJson =
  null | boolean | number | string | readonly LegacyJson[] | { readonly [key: string]: LegacyJson };
interface LegacyHlcStorage {
  get(key: string): Promise<unknown>;
  set(key: string, value: Readonly<Record<string, LegacyJson>>): Promise<void>;
}
declare const legacyStorage: LegacyHlcStorage;
const physicalClock: HlcPhysicalClock = () => 1_000;
const rootClockConstructor: typeof HybridLogicalClock = RootHybridLogicalClock;
const opened = HybridLogicalClock.open(
  'device-a',
  storage,
  physicalClock,
) satisfies Promise<HybridLogicalClock>;
const ephemeral = HybridLogicalClock.open(
  'device-a',
  undefined,
  physicalClock,
) satisfies Promise<HybridLogicalClock>;
const legacyOpened = HybridLogicalClock.open(
  'device-a',
  legacyStorage,
  physicalClock,
) satisfies Promise<HybridLogicalClock>;
const encoded = encodeHybridLogicalTimestamp(1_000, 2) satisfies number;
const decoded: Readonly<{ wallTimeMs: number; counter: number }> =
  decodeHybridLogicalTimestamp(encoded);
const ordering = compareHybridLogicalTimestamps(encoded, encoded) satisfies -1 | 0 | 1 | null;
const errorCode = new HybridLogicalClockError('invalid_timestamp', 'invalid')
  .code satisfies HybridLogicalClockErrorCode;

declare const state: HybridLogicalClockState;

export {
  decoded,
  encoded,
  ephemeral,
  errorCode,
  HLC_COUNTERS_PER_MILLISECOND,
  HLC_STORAGE_KEY,
  MAX_HLC_TIMESTAMP,
  legacyOpened,
  opened,
  ordering,
  rootClockConstructor,
  state,
};
