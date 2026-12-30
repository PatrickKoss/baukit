import {
  StorageError,
  type JsonValue,
  type RecordStore,
  type ReentrantStorageTransaction,
  type StorageTransaction,
  type StoredRecord,
  type TransactionalStorageStore,
} from './contracts.js';
import { InMemoryStore } from './memory.js';

/** Record shape the differential streams write. */
export interface DifferentialRecord extends StoredRecord {
  readonly label: string;
  readonly payload: JsonValue;
}

/** A store factory; every call returns a fresh, empty store. */
export type DifferentialStoreFactory = () => Promise<TransactionalStorageStore<DifferentialRecord>>;

export interface StorageDifferentialOptions {
  /** First seed of the run. Each seed generates one command stream. */
  readonly firstSeed?: number;
  readonly seeds?: number;
  readonly steps?: number;
}

/** One command of a generated stream. */
export type StorageCommand =
  | { readonly kind: 'kv.set'; readonly key: string; readonly value: JsonValue }
  | { readonly kind: 'kv.get' | 'kv.delete'; readonly key: string }
  | { readonly kind: 'kv.clearPrefix'; readonly prefix: string }
  | { readonly kind: 'kv.clear' }
  | { readonly kind: 'record.put'; readonly record: DifferentialRecord }
  | { readonly kind: 'record.putMany'; readonly records: readonly DifferentialRecord[] }
  | { readonly kind: 'record.get' | 'record.delete'; readonly id: string }
  | { readonly kind: 'record.deleteMany'; readonly ids: readonly string[] }
  | {
      readonly kind: 'record.list';
      readonly limit: number;
      readonly restart: boolean;
      readonly prefix?: string;
    }
  | { readonly kind: 'schema.set'; readonly version: number }
  | { readonly kind: 'schema.get' }
  | {
      readonly kind: 'attempt' | 'transaction';
      readonly commands: readonly StorageCommand[];
      readonly rollback: boolean;
    };

/** One step of the shortest failing stream, with what each store returned. */
export interface DivergentStep {
  readonly command: StorageCommand;
  readonly memory: string;
  readonly adapter: string;
}

const DEFAULT_SEEDS = 16;
const DEFAULT_STEPS = 40;
const MAX_SHRINK_RUNS = 200;
const KEYS = ['a', 'a/1', 'a/2', 'b', 'b/1'] as const;
const PREFIXES = ['a', 'a/', 'b', 'c'] as const;
const IDS = ['r1', 'r2', 'r3', 's4', 's5'] as const;
const ID_PREFIXES = ['r', 's', 's5'] as const;
const SCHEMA_NAME = 'differential';
const UINT32 = 0x1_0000_0000;
const ROLLBACK = new Error('differential rollback');

/** The stream that made the memory store and the adapter disagree, shrunk to its shortest form. */
export class StorageDivergenceError extends Error {
  public override readonly name = 'StorageDivergenceError';

  public constructor(
    public readonly seed: number,
    public readonly originalLength: number,
    public readonly steps: readonly DivergentStep[],
  ) {
    super(describeDivergence(seed, originalLength, steps));
  }
}

function describeDivergence(
  seed: number,
  originalLength: number,
  steps: readonly DivergentStep[],
): string {
  const lines = steps.map((step, index) => {
    const command = JSON.stringify(step.command);
    if (step.memory === step.adapter) return `  ${String(index + 1)}. ${command} -> ${step.memory}`;
    return `  ${String(index + 1)}. ${command} -> memory ${step.memory}, adapter ${step.adapter}`;
  });
  return [
    `adapter diverged from InMemoryStore on seed ${String(seed)}, shrunk from ${String(originalLength)} to ${String(steps.length)} steps:`,
    ...lines,
  ].join('\n');
}

/** mulberry32: a small seeded generator, so a failing seed replays the same stream. */
class SeededRandom {
  private state: number;

  public constructor(seed: number) {
    this.state = seed >>> 0;
  }

  public next(): number {
    this.state = (this.state + 0x6d2b79f5) >>> 0;
    let value = this.state;
    value = Math.imul(value ^ (value >>> 15), value | 1);
    value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
    return ((value ^ (value >>> 14)) >>> 0) / UINT32;
  }

  public below(bound: number): number {
    return Math.floor(this.next() * bound);
  }

  public pick<T>(items: readonly [T, ...T[]]): T {
    return items[this.below(items.length)] ?? items[0];
  }
}

function generateValue(random: SeededRandom): JsonValue {
  const values: [JsonValue, ...JsonValue[]] = [
    null,
    random.below(100),
    `v${String(random.below(10))}`,
    [random.below(5), true],
    { nested: random.below(5) },
  ];
  return random.pick(values);
}

function generateRecord(random: SeededRandom): DifferentialRecord {
  const id = random.pick(IDS);
  return { id, label: `${id}-${String(random.below(10))}`, payload: generateValue(random) };
}

function generateMany<T>(random: SeededRandom, generate: (random: SeededRandom) => T): T[] {
  return Array.from({ length: random.below(4) }, () => generate(random));
}

function generateReadOrDelete(random: SeededRandom): StorageCommand {
  const pickId = (): string => random.pick(IDS);
  switch (random.below(3)) {
    case 0:
      return { kind: 'record.get', id: pickId() };
    case 1:
      return { kind: 'record.delete', id: pickId() };
    default:
      return { kind: 'record.deleteMany', ids: generateMany(random, pickId) };
  }
}

function generateList(random: SeededRandom): StorageCommand {
  const limit = random.below(3) + 1;
  if (random.below(4) !== 0) return { kind: 'record.list', limit, restart: random.below(3) === 0 };
  return { kind: 'record.list', limit, restart: true, prefix: random.pick(ID_PREFIXES) };
}

function generateSimple(random: SeededRandom): StorageCommand {
  switch (random.below(11)) {
    case 0:
    case 1:
      return { kind: 'kv.set', key: random.pick(KEYS), value: generateValue(random) };
    case 2:
      return { kind: 'kv.get', key: random.pick(KEYS) };
    case 3:
      return { kind: 'kv.delete', key: random.pick(KEYS) };
    case 4:
      return random.below(4) === 0
        ? { kind: 'kv.clear' }
        : { kind: 'kv.clearPrefix', prefix: random.pick(PREFIXES) };
    case 5:
      return { kind: 'record.put', record: generateRecord(random) };
    case 6:
      return { kind: 'record.putMany', records: generateMany(random, generateRecord) };
    case 7:
      return generateReadOrDelete(random);
    case 8:
      return generateList(random);
    case 9:
      return { kind: 'schema.set', version: random.below(5) };
    default:
      return { kind: 'schema.get' };
  }
}

function generateGroup(
  random: SeededRandom,
  kind: 'attempt' | 'transaction',
  generate: (random: SeededRandom) => StorageCommand,
): StorageCommand {
  const length = random.below(4) + 1;
  return {
    kind,
    commands: Array.from({ length }, () => generate(random)),
    rollback: random.below(3) === 0,
  };
}

function generateInTransaction(random: SeededRandom): StorageCommand {
  return random.below(3) === 0
    ? generateGroup(random, 'attempt', generateSimple)
    : generateSimple(random);
}

function generateCommand(random: SeededRandom): StorageCommand {
  if (random.below(8) !== 0) return generateSimple(random);
  return generateGroup(random, 'transaction', generateInTransaction);
}

/** The list cursor a client keeps; cursors are opaque, so each store keeps its own. */
interface Client {
  cursor: string | null;
}

function failure(cause: unknown): string {
  if (cause instanceof StorageError) return `error ${cause.code}`;
  return cause === ROLLBACK ? 'rolled back' : 'error';
}

type RecordCommand = Extract<StorageCommand, { readonly kind: `record.${string}` }>;

function isRecordCommand(command: StorageCommand): command is RecordCommand {
  return command.kind.startsWith('record.');
}

async function runOnRecords(
  records: RecordStore<DifferentialRecord>,
  command: RecordCommand,
  client: Client,
): Promise<unknown> {
  switch (command.kind) {
    case 'record.put':
      return records.put(command.record);
    case 'record.putMany':
      return records.putMany(command.records);
    case 'record.get':
      return records.get(command.id);
    case 'record.delete':
      return records.delete(command.id);
    case 'record.deleteMany':
      return records.deleteMany(command.ids);
    case 'record.list': {
      const { limit, prefix, restart } = command;
      const cursor = restart ? null : client.cursor;
      const page = await records.list({
        cursor,
        limit,
        ...(prefix === undefined ? {} : { prefix }),
      });
      client.cursor = page.nextCursor;
      return { items: page.items, terminal: page.nextCursor === null };
    }
  }
}

async function runSimple(
  view: StorageTransaction<DifferentialRecord>,
  command: StorageCommand,
  client: Client,
): Promise<unknown> {
  if (isRecordCommand(command)) return runOnRecords(view.records, command, client);
  switch (command.kind) {
    case 'kv.set':
      return view.keyValues.set(command.key, command.value);
    case 'kv.get':
      return view.keyValues.get(command.key);
    case 'kv.delete':
      return view.keyValues.delete(command.key);
    case 'kv.clearPrefix':
      return view.keyValues.clearPrefix(command.prefix);
    case 'kv.clear':
      return view.keyValues.clear();
    case 'schema.set':
      return view.schemaMetadata.setSchemaMeta({ name: SCHEMA_NAME, version: command.version });
    case 'schema.get':
      return view.schemaMetadata.getSchemaMeta();
    case 'attempt':
    case 'transaction':
      return 'nested transactions are not generated';
  }
}

async function runGroup(
  context: ReentrantStorageTransaction<DifferentialRecord>,
  { commands, rollback }: Extract<StorageCommand, { readonly rollback: boolean }>,
  client: Client,
): Promise<unknown[]> {
  const results: unknown[] = [];
  for (const step of commands) {
    const result = await (step.kind === 'attempt'
      ? runAttempt(context, step, client)
      : runSimple(context, step, client));
    results.push(result ?? null);
  }
  if (rollback) throw ROLLBACK;
  return results;
}

/** Reports a rolled back attempt as a result, so that its transaction goes on. */
async function runAttempt(
  transaction: ReentrantStorageTransaction<DifferentialRecord>,
  command: Extract<StorageCommand, { readonly rollback: boolean }>,
  client: Client,
): Promise<unknown> {
  const before = client.cursor;
  try {
    return await transaction.attempt((context) => runGroup(context, command, client));
  } catch (cause) {
    if (cause !== ROLLBACK) throw cause;
    client.cursor = before;
    return failure(cause);
  }
}

async function runCommand(
  store: TransactionalStorageStore<DifferentialRecord>,
  command: StorageCommand,
  client: Client,
): Promise<string> {
  const before = client.cursor;
  try {
    if (command.kind !== 'transaction' && command.kind !== 'attempt') {
      return JSON.stringify((await runSimple(store, command, client)) ?? null);
    }
    return JSON.stringify(
      await store.withTransaction((transaction) => runGroup(transaction, command, client)),
    );
  } catch (cause) {
    client.cursor = before;
    return failure(cause);
  }
}

async function replay(
  makeStore: DifferentialStoreFactory,
  commands: readonly StorageCommand[],
): Promise<DivergentStep[] | undefined> {
  const memory = new InMemoryStore<DifferentialRecord>();
  const adapter = await makeStore();
  const memoryClient: Client = { cursor: null };
  const adapterClient: Client = { cursor: null };
  const steps: DivergentStep[] = [];
  try {
    for (const command of commands) {
      const left = await runCommand(memory, command, memoryClient);
      const right = await runCommand(adapter, command, adapterClient);
      steps.push({ command, memory: left, adapter: right });
      if (left !== right) return steps;
    }
    return undefined;
  } finally {
    await memory.close();
    await adapter.close();
  }
}

async function shrink(
  makeStore: DifferentialStoreFactory,
  failing: readonly StorageCommand[],
): Promise<DivergentStep[]> {
  let commands = [...failing];
  let steps = (await replay(makeStore, commands)) ?? [];
  commands = steps.map((step) => step.command);
  let runs = 0;
  let index = 0;
  while (index < commands.length && runs < MAX_SHRINK_RUNS) {
    runs += 1;
    const candidate = commands.filter((_, position) => position !== index);
    const diverged = await replay(makeStore, candidate);
    if (diverged === undefined) {
      index += 1;
      continue;
    }
    steps = diverged;
    commands = diverged.map((step) => step.command);
  }
  return steps;
}

/**
 * Runs seeded command streams against `InMemoryStore` and the adapter `makeStore` returns,
 * step by step, and throws a `StorageDivergenceError` with the shortest failing stream when
 * they disagree.
 *
 * The streams leave out what the contract does not fix: list cursors are opaque, so each
 * store pages with its own and only items and the terminal flag are compared. Keys and ids
 * are ASCII, where JavaScript, IndexedDB and SQLite agree on order. Commands run one at a
 * time, so concurrent transactions stay out.
 */
export async function checkStorageDifferential(
  makeStore: DifferentialStoreFactory,
  options: StorageDifferentialOptions = {},
): Promise<void> {
  const firstSeed = options.firstSeed ?? 1;
  const seeds = options.seeds ?? DEFAULT_SEEDS;
  const steps = options.steps ?? DEFAULT_STEPS;
  for (let seed = firstSeed; seed < firstSeed + seeds; seed += 1) {
    const random = new SeededRandom(seed);
    const commands = Array.from({ length: steps }, () => generateCommand(random));
    const diverged = await replay(makeStore, commands);
    if (diverged === undefined) continue;
    throw new StorageDivergenceError(
      seed,
      commands.length,
      await shrink(
        makeStore,
        diverged.map((step) => step.command),
      ),
    );
  }
}
