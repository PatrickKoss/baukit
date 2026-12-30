import type {
  SyncConformanceAdapter,
  SyncConformanceChange,
  SyncConformanceEntityRef,
  SyncConformanceFullResyncCallbacks,
  SyncConformancePushWire,
  SyncConformanceRow,
  SyncConformanceScenario,
} from './conformance.js';

const MODEL = 'ClientSync';
const DELETED_VALUE = '(deleted)';
const NO_ROW: TracedRow = { time: 0, value: 'none' };

type TraceField = string | number | readonly string[];
type Fields = Readonly<Record<string, TraceField>>;

/** One line of a trace. `@baukit/trace-validation` encodes it. */
export interface SyncConformanceTraceRecord {
  readonly model: string;
  readonly node: string;
  readonly event: string;
  readonly args: Fields;
  readonly state: Fields;
}

/** The part of a `TraceSink` from `@baukit/trace-validation` that the tracer uses. */
export interface SyncConformanceTraceSink {
  emit(record: SyncConformanceTraceRecord): void;
  finish(): void;
}

interface TracedRow {
  readonly time: number;
  readonly value: string;
}

interface TracedEdit {
  readonly client: string;
  readonly row: string;
}

interface TracedPush<T> {
  readonly wire: T;
  readonly changes: readonly string[];
}

interface DeviceReader<TClient> {
  rows(client: TClient): Promise<readonly SyncConformanceRow[]>;
  pendingIds(client: TClient): Promise<readonly string[]>;
  refused(client: TClient): Promise<readonly SyncConformanceEntityRef[]>;
}

const rowName = (ref: SyncConformanceEntityRef): string => `${ref.entityType}.${ref.entityId}`;

const changeValue = (change: SyncConformanceChange): string =>
  change.operation === 'delete' ? DELETED_VALUE : (change.value ?? '');

function tracedRows(rows: readonly SyncConformanceRow[]): Map<string, TracedRow> {
  return new Map(
    rows.map((row) => [
      rowName(row),
      { time: row.logicalTime, value: row.deleted ? DELETED_VALUE : (row.value ?? '') },
    ]),
  );
}

/** The lines of one scenario. Every line names one device and one row. */
class ScenarioTrace<TClient> {
  private readonly rows = new Set<string>();
  private readonly edits = new Map<string, TracedEdit>();
  private readonly names: ReadonlyMap<TClient, string>;
  private ended = false;

  public constructor(
    private readonly sink: SyncConformanceTraceSink,
    private readonly device: DeviceReader<TClient>,
    clients: readonly [TClient, TClient],
  ) {
    this.names = new Map([
      [clients[0], 'a'],
      [clients[1], 'b'],
    ]);
  }

  public finish(): void {
    this.sink.finish();
  }

  /** Leaves out all later lines. */
  public end(): void {
    this.ended = true;
  }

  public async edited(client: TClient, change: SyncConformanceChange): Promise<void> {
    const row = rowName(change);
    this.rows.add(row);
    this.edits.set(change.changeId, { client: this.nameOf(client), row });
    const args = {
      change: change.changeId,
      time: change.logicalTime,
      value: changeValue(change),
    };
    await this.deviceLine(client, 'Edit', new Map([[row, args]]));
  }

  public async settled(client: TClient, changes: readonly string[]): Promise<void> {
    const lines = new Map(
      [...this.byRow(changes)].map(([row, ids]) => [row, { changes: ids }] as const),
    );
    await this.deviceLine(client, 'Settle', lines);
  }

  public async everyRow(client: TClient, event: 'ApplyPage' | 'Reset' | 'Rollback'): Promise<void> {
    await this.deviceLine(client, event, new Map([...this.rows].map((row) => [row, {}])));
  }

  public pushed(
    changes: readonly string[],
    before: ReadonlyMap<string, TracedRow>,
    after: ReadonlyMap<string, TracedRow>,
  ): void {
    const submitter = changes.map((id) => this.edits.get(id)?.client).find(Boolean);
    for (const [row, ids] of this.byRow(changes)) {
      const { time, value } = after.get(row) ?? NO_ROW;
      if (submitter !== undefined) {
        const state = { server: value, server_time: time };
        this.line({ client: submitter, row }, 'Submit', { changes: ids }, state);
      }
      const previous = before.get(row) ?? NO_ROW;
      if (previous.time === time && previous.value === value) continue;
      for (const client of this.names.values()) {
        if (client !== submitter) this.line({ client, row }, 'ServerWrite', { time, value });
      }
    }
  }

  public seeded(change: SyncConformanceChange): void {
    const row = rowName(change);
    this.rows.add(row);
    const args = { time: change.logicalTime, value: changeValue(change) };
    for (const client of this.names.values()) this.line({ client, row }, 'ServerWrite', args);
  }

  public purged(rows: readonly SyncConformanceEntityRef[]): void {
    for (const row of rows.map(rowName)) {
      for (const client of this.names.values()) this.line({ client, row }, 'PurgeTombstone', {});
    }
  }

  private nameOf(client: TClient): string {
    const name = this.names.get(client);
    if (name === undefined) throw new Error('the traced client does not belong to the scenario');
    return name;
  }

  private byRow(changes: readonly string[]): Map<string, string[]> {
    const grouped = new Map<string, string[]>();
    for (const id of changes) {
      const row = this.edits.get(id)?.row;
      if (row === undefined) throw new Error(`pending ID ${id} is not the changeId of an edit`);
      grouped.set(row, [...(grouped.get(row) ?? []), id]);
    }
    return grouped;
  }

  private async deviceLine(
    client: TClient,
    event: string,
    lines: ReadonlyMap<string, Fields>,
  ): Promise<void> {
    const shown = tracedRows(await this.device.rows(client));
    const pending = this.byRow(await this.device.pendingIds(client));
    const refused = new Set((await this.device.refused(client)).map(rowName));
    for (const [row, args] of lines) {
      const { time, value } = shown.get(row) ?? NO_ROW;
      const state = {
        kept: refused.has(row) ? 1 : 0,
        local: value,
        local_time: time,
        pending: pending.get(row) ?? [],
      };
      this.line({ client: this.nameOf(client), row }, event, args, state);
    }
  }

  private line({ client, row }: TracedEdit, event: string, args: Fields, state: Fields = {}): void {
    if (this.ended) return;
    this.sink.emit({
      model: MODEL,
      node: client,
      event,
      args: { ...args, client, row },
      state,
    });
  }
}

class ScenarioTraces<TClient, TServer> {
  private readonly byMember = new Map<TClient | TServer, ScenarioTrace<TClient>>();
  private opened = 0;

  public constructor(
    private readonly openSink: (scenario: number) => SyncConformanceTraceSink,
    private readonly device: DeviceReader<TClient>,
  ) {}

  public open(scenario: SyncConformanceScenario<TClient, TServer>): void {
    this.opened += 1;
    const trace = new ScenarioTrace(this.openSink(this.opened), this.device, scenario.clients);
    for (const member of [...scenario.clients, scenario.server]) this.byMember.set(member, trace);
  }

  public of(member: TClient | TServer): ScenarioTrace<TClient> {
    const trace = this.byMember.get(member);
    if (trace === undefined) throw new Error('the scenario was not created by this adapter');
    return trace;
  }

  /** Runs one local transaction and logs what the device shows after it. */
  public async transaction(
    client: TClient,
    event: 'ApplyPage' | 'Reset',
    run: () => Promise<void> | void,
  ): Promise<void> {
    await this.committed(client, run);
    await this.of(client).everyRow(client, event);
  }

  /** The model has no step for a swap, so the trace of the scenario ends at a swap that commits. */
  public async swap(client: TClient, run: () => Promise<void> | void): Promise<void> {
    await this.committed(client, run);
    this.of(client).end();
  }

  private async committed(client: TClient, run: () => Promise<void> | void): Promise<void> {
    try {
      await run();
    } catch (error) {
      await this.of(client).everyRow(client, 'Rollback');
      throw error;
    }
  }

  public close(scenario: SyncConformanceScenario<TClient, TServer>): void {
    const trace = this.of(scenario.server);
    for (const member of [...scenario.clients, scenario.server]) this.byMember.delete(member);
    trace.finish();
  }
}

/** The request carries the change IDs, so the server side knows which edits it answers. */
function traceWire<TPending, TPushRequest, TPushResponse, TRemoteChange>(
  wire: SyncConformancePushWire<TPending, TPushRequest, TPushResponse, TRemoteChange>,
  ids: (pending: readonly TPending[]) => readonly string[],
): SyncConformancePushWire<TPending, TracedPush<TPushRequest>, TPushResponse, TRemoteChange> {
  return {
    encodePush: async (pending) => ({
      wire: await wire.encodePush(pending),
      changes: ids(pending),
    }),
    decodePush: (response, submitted) => wire.decodePush(response, submitted),
  };
}

type ServerPart<TServer, TPushRequest, TPushResponse, TPullResponse, TCursor> =
  SyncConformanceAdapter<
    unknown,
    TServer,
    unknown,
    TPushRequest,
    TPushResponse,
    TPullResponse,
    unknown,
    TCursor
  >['server'];

function traceServer<TClient, TServer, TPushRequest, TPushResponse, TPullResponse, TCursor>(
  server: ServerPart<TServer, TPushRequest, TPushResponse, TPullResponse, TCursor>,
  traces: ScenarioTraces<TClient, TServer>,
): ServerPart<TServer, TracedPush<TPushRequest>, TPushResponse, TPullResponse, TCursor> {
  return {
    acceptPush: async (target, request) => {
      const before = tracedRows(await server.snapshot(target));
      const response = await server.acceptPush(target, request.wire);
      const after = tracedRows(await server.snapshot(target));
      traces.of(target).pushed(request.changes, before, after);
      return response;
    },
    servePull: (target, cursor, pageSize) => server.servePull(target, cursor, pageSize),
    seed: async (target, change) => {
      await server.seed(target, change);
      traces.of(target).seeded(change);
    },
    snapshot: (target) => server.snapshot(target),
    failNextPush: (target, failure) => server.failNextPush(target, failure),
    omitNextPushOutcome: (target) => server.omitNextPushOutcome(target),
    faultNextPull: (target, fault) => server.faultNextPull(target, fault),
  };
}

function traceResync<TClient, TServer, TCursor, TRemoteChange>(
  resync: SyncConformanceFullResyncCallbacks<TClient, TServer, TCursor, TRemoteChange>,
  traces: ScenarioTraces<TClient, TServer>,
): SyncConformanceFullResyncCallbacks<TClient, TServer, TCursor, TRemoteChange> {
  const swap = resync.swap?.bind(resync);
  return {
    zeroCursor: resync.zeroCursor,
    decodeStaleCursor: (error) => resync.decodeStaleCursor(error),
    isResetSafe: (client, stale) => resync.isResetSafe(client, stale),
    setResetSafe: (client, safe) => resync.setResetSafe(client, safe),
    readResetCount: (client) => resync.readResetCount(client),
    rejectNextZeroCursor: (target, horizon) => resync.rejectNextZeroCursor(target, horizon),
    reset: (client, stale, options) =>
      traces.transaction(client, 'Reset', () => resync.reset(client, stale, options)),
    ...(swap === undefined
      ? {}
      : {
          swap: (client, changes, cursor, options) =>
            traces.swap(client, () => swap(client, changes, cursor, options)),
        }),
    purgeTombstones: async (target, rows) => {
      const horizon = await resync.purgeTombstones(target, rows);
      traces.of(target).purged(rows);
      return horizon;
    },
  };
}

/**
 * Wraps an adapter so that every conformance scenario writes a trace for the TLA+ model ClientSync.
 * `openSink` gets the number of the scenario, starting at 1, and returns a sink for its lines. The
 * conformance cases behave as without the wrapper.
 */
export function traceSyncConformance<
  TClient,
  TServer,
  TPending,
  TPushRequest,
  TPushResponse,
  TPullResponse,
  TRemoteChange,
  TCursor,
>(
  adapter: SyncConformanceAdapter<
    TClient,
    TServer,
    TPending,
    TPushRequest,
    TPushResponse,
    TPullResponse,
    TRemoteChange,
    TCursor
  >,
  openSink: (scenario: number) => SyncConformanceTraceSink,
): SyncConformanceAdapter<
  TClient,
  TServer,
  TPending,
  TracedPush<TPushRequest>,
  TPushResponse,
  TPullResponse,
  TRemoteChange,
  TCursor
> {
  const { outbox, local, wire, server, refusedRows, fullResync } = adapter;
  const ids = (pending: readonly TPending[]): string[] =>
    pending.map((item) => outbox.pendingId(item));
  const traces = new ScenarioTraces<TClient, TServer>(openSink, {
    rows: async (client) => local.snapshot(client),
    pendingIds: async (client) => ids(await outbox.listPending(client)),
    refused: async (client) => refusedRows.list(client),
  });
  return {
    createScenario: async () => {
      const scenario = await adapter.createScenario();
      traces.open(scenario);
      return scenario;
    },
    disposeScenario: async (scenario) => {
      await adapter.disposeScenario?.(scenario);
      traces.close(scenario);
    },
    outbox: {
      enqueue: async (client, change) => {
        await outbox.enqueue(client, change);
        await traces.of(client).edited(client, change);
      },
      listPending: (client) => outbox.listPending(client),
      pendingId: (pending) => outbox.pendingId(pending),
      listRejected: (client) => outbox.listRejected(client),
    },
    local: {
      readCursor: (client) => local.readCursor(client),
      applyPullPage: (client, page, options) =>
        traces.transaction(client, 'ApplyPage', () => local.applyPullPage(client, page, options)),
      snapshot: (client) => local.snapshot(client),
      readPendingState: (client) => local.readPendingState(client),
      applySubmittedBatchOutcome: async (client, outcome) => {
        await local.applySubmittedBatchOutcome(client, outcome);
        await traces.of(client).settled(client, ids(outcome.submitted));
      },
    },
    wire: {
      ...traceWire(wire, ids),
      decodePull: (response) => wire.decodePull(response),
      compareCursors: (left, right) => wire.compareCursors(left, right),
    },
    server: traceServer(server, traces),
    refusedRows,
    ...(fullResync === undefined ? {} : { fullResync: traceResync(fullResync, traces) }),
  };
}
