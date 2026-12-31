import { describe, expect, it } from 'vitest';
import { createSyncConformanceTests } from '@baukit/sync-client/conformance';
import { TraceRun, traceSinkFromEnv } from '@baukit/trace-validation';

import { type SyncConformanceTraceRecord, traceSyncConformance } from './conformance.js';
import { rowKey } from './test-support/conformance-fake-refused.js';
import { adapterWith, type FakeAdapter, type FakeDefect } from './test-support/conformance-fake.js';

const BEHIND_EDIT = 'a refused edit from a clock behind the pulled row gives way to that row';
const BEHIND_DELETION =
  'a refused deletion from a clock behind the pulled row brings that row back';
const PULLED_NEWER_ROW = 'a refused edit gives way to a newer row pulled before the push';
const PULLED_TOMBSTONE = 'a refused edit gives way to a tombstone pulled before the push';
const SAME_REVISION = 'a refused edit takes the server row at the revision the client already has';

const SAME_TIME = 'an edit and a pulled row with the same time end as one row on both devices';
const STALE_PULL = 'a stale pull commits its cursor without replacing a pending local value';

const OLDER_REJECTION = 'an older rejected submission cannot replace a newer pending value';
const LOST_ANSWER = 'a newer server row arrives when the answer to a push was lost';

const REFUSED = 'a refused row is kept and the rows after it arrive';
const UNKNOWN_TYPE = 'a row of an unknown type is kept until the app knows it';
const CHILD_FIRST = 'a child that arrives before its parent is applied';
const PARENT_LATER = 'a parent arrives on a later page than its children';
const NEWER_REVISION = 'a newer revision replaces a refused row';
const NEWER_EDIT = 'a refused row does not replace a newer local edit';
const REFUSED_ANSWER = 'the server row of a refused edit is kept when refused';
const STORAGE_FAILURE = 'a storage failure is not a refused row';
const SWAP = 'two rows swap a unique value on one page';
const SWAP_OVER_PAGES = 'two rows swap a unique value over two pages';
const RESYNC_SWAP = 'a full resync swap exchanges the rows of the server and keeps unsent changes';
const RESYNC_SWAP_REFUSED_EDIT = 'a full resync swap takes a newer server row for a refused edit';
const FIRST_LOAD_SWAP = 'a first load that swaps removes a pushed row that the server has purged';
const RESYNC_SWAP_STOPS = 'a full resync swap that stops before its commit changes nothing';
const RESYNC_SWAP_REFUSED =
  'a full resync swap keeps only the refused rows that the server still has';
const RESYNC_CLEARS = 'a full resync clears the refused rows';

const REFUSED_ROW_CASES = [
  REFUSED,
  UNKNOWN_TYPE,
  CHILD_FIRST,
  PARENT_LATER,
  NEWER_REVISION,
  NEWER_EDIT,
  REFUSED_ANSWER,
  STORAGE_FAILURE,
  SWAP,
  SWAP_OVER_PAGES,
  RESYNC_CLEARS,
  RESYNC_SWAP_STOPS,
  RESYNC_SWAP_REFUSED,
];
const INTERRUPTED = 'an interrupted local transaction preserves data, cursor, and pending work';

const adapter = adapterWith();

async function failingCases(tested: FakeAdapter): Promise<string[]> {
  const failed: string[] = [];
  for (const testCase of createSyncConformanceTests(tested)) {
    await testCase.run().catch(() => failed.push(testCase.name));
  }
  return failed;
}

/** A client that moves a waiting edit one step past a pulled row with the same time. */
function movingAdapter(): FakeAdapter {
  const moving = adapterWith();
  const applyPullPage = moving.local.applyPullPage.bind(moving.local);
  moving.local.applyPullPage = async (client, page, options) => {
    await applyPullPage(client, page, options);
    for (const { row } of page.changes) {
      const waiting = client.outbox.find(
        ({ entityType, entityId, logicalTime }) =>
          entityType === row.entityType &&
          entityId === row.entityId &&
          logicalTime === row.logicalTime,
      );
      const shown = client.rows.get(rowKey(row));
      if (waiting === undefined || shown === undefined) continue;
      waiting.logicalTime += 1;
      shown.row.logicalTime = waiting.logicalTime;
    }
  };
  return moving;
}

describe('sync conformance harness', () => {
  const traced = traceSyncConformance(adapter, (scenario) =>
    traceSinkFromEnv(new TraceRun('sync_conformance', scenario)),
  );
  for (const testCase of createSyncConformanceTests(traced)) {
    it(testCase.name, () => testCase.run());
  }

  it.each<[string, readonly FakeDefect[], readonly string[]]>([
    [
      'settles every edit of a row with one answer',
      ['answer settles every edit of the row'],
      ['an older accepted submission settles only its exact pending rows', OLDER_REJECTION],
    ],
    [
      'replaces a newer edit with the row of a refusal',
      ['refusal replaces a newer edit'],
      [OLDER_REJECTION],
    ],
    [
      'replaces a newer row with an old page',
      ['old page replaces a newer row'],
      ['a page pulled before an accepted push does not bring the old row back'],
    ],
    [
      'replaces a pending edit with a pulled row of the same time',
      ['equal page replaces a pending edit'],
      [STALE_PULL, SAME_TIME],
    ],
    ['hides a newer row behind a pending edit', ['pending edit hides a newer row'], [LOST_ANSWER]],
    [
      'settles a refused edit without the server row',
      ['refusal settles without the server row'],
      [BEHIND_EDIT, BEHIND_DELETION, SAME_REVISION, SAME_TIME],
    ],
    [
      'hides a pulled row behind an edit and settles its refusal without that row',
      ['pending edit hides a newer row', 'refusal settles without the server row'],
      [
        LOST_ANSWER,
        BEHIND_EDIT,
        BEHIND_DELETION,
        PULLED_NEWER_ROW,
        PULLED_TOMBSTONE,
        SAME_REVISION,
        SAME_TIME,
      ],
    ],
    [
      'takes a refused row only at a newer revision',
      ['refusal applies only a newer revision'],
      [BEHIND_EDIT, BEHIND_DELETION, SAME_REVISION],
    ],
    [
      'takes a refused row only with a newer time',
      ['refusal applies only a newer time'],
      [SAME_REVISION, SAME_TIME],
    ],
    [
      'waits with the reset until every refused edit is resolved',
      ['recorded refusal blocks the reset'],
      ['an unresolved refused edit does not block a full resync'],
    ],
    ['stops the pull at a row the app refuses', ['refused row stops the page'], REFUSED_ROW_CASES],
    [
      'moves the cursor past a refused row without keeping it',
      ['cursor moves past a refused row'],
      REFUSED_ROW_CASES.filter((name) => name !== NEWER_EDIT),
    ],
    [
      'never tries a refused row again',
      ['refused rows are never tried again'],
      [REFUSED, UNKNOWN_TYPE, CHILD_FIRST, PARENT_LATER, REFUSED_ANSWER, SWAP, SWAP_OVER_PAGES],
    ],
    [
      'replaces a newer edit with a refused row',
      ['refused row replaces a newer row'],
      [NEWER_EDIT],
    ],
    ['cannot swap unique values', ['unique values are not released'], [SWAP, SWAP_OVER_PAGES]],
    [
      'takes a storage failure for a refused row',
      ['storage failure counts as a refusal'],
      [INTERRUPTED, STORAGE_FAILURE],
    ],
    ['keeps refused rows over a full resync', ['reset leaves the refused rows'], [RESYNC_CLEARS]],
    [
      'drops a row that was never sent in a swap',
      ['swap drops rows that were never sent'],
      [RESYNC_SWAP, FIRST_LOAD_SWAP],
    ],
    [
      'leaves a newer row out of a swap because of a rejection record',
      ['swap skips every row with a refused edit'],
      [RESYNC_SWAP_REFUSED_EDIT],
    ],
    [
      'keeps a pushed row in a first load that swaps',
      ['swap keeps pushed rows without a cursor'],
      [FIRST_LOAD_SWAP],
    ],
    ['commits a part of a swap', ['swap commits before it is complete'], [RESYNC_SWAP_STOPS]],
    ['keeps refused rows over a swap', ['swap leaves the refused rows'], [RESYNC_SWAP_REFUSED]],
  ])('rejects an adapter that %s', async (_, defects, caseNames) => {
    expect(await failingCases(adapterWith(new Set(defects)))).toEqual(caseNames);
  });

  it('names what a page with the same time did to an edit that waits', async () => {
    const tested = adapterWith(new Set<FakeDefect>(['equal page replaces a pending edit']));
    const sameTime = createSyncConformanceTests(tested).find(({ name }) => name === SAME_TIME);
    await expect(sameTime?.run()).rejects.toThrow(
      'a pulled row with the same time replaced an edit that was not sent yet',
    );
  });

  it('accepts a client that moves a waiting edit past a pulled row of the same time', async () => {
    expect(await failingCases(movingAdapter())).toEqual([]);
  });

  it('accepts a server that refuses a change to a row the client had not read', async () => {
    expect(await failingCases(adapterWith(undefined, true))).toEqual([]);
  });

  it('traces what every device shows after each step', async () => {
    const lines: SyncConformanceTraceRecord[] = [];
    let finished = 0;
    const recording = traceSyncConformance(adapter, () => ({
      emit: (record) => lines.push(record),
      finish: () => (finished += 1),
    }));
    const lostAnswer = createSyncConformanceTests(recording).find(
      ({ name }) => name === LOST_ANSWER,
    );
    await lostAnswer?.run();

    expect(finished).toBe(1);
    expect(
      lines
        .filter(({ node }) => node === 'a')
        .map(({ event, state }) => [event, state['local'] ?? state['server'], state['pending']]),
    ).toEqual([
      ['Edit', 'local', ['change-lost']],
      ['Submit', 'local', undefined],
      ['ServerWrite', undefined, undefined],
      ['ApplyPage', 'server', ['change-lost']],
      ['Submit', 'server', undefined],
      ['Settle', 'server', []],
      ['ApplyPage', 'server', []],
    ]);
    expect(lines.filter(({ node }) => node === 'b').map(({ event }) => event)).toEqual([
      'ServerWrite',
      'ServerWrite',
    ]);
  });

  it('traces a swap that commits and one that stops', async () => {
    const events: string[] = [];
    const recording = traceSyncConformance(adapter, () => ({
      emit: ({ event }) => events.push(event),
      finish: () => events.push('finish'),
    }));
    const cases = createSyncConformanceTests(recording);
    await cases.find(({ name }) => name === RESYNC_SWAP_STOPS)?.run();
    expect(events).toContain('Rollback');
    expect(events).not.toContain('Swap');
    events.length = 0;
    await cases.find(({ name }) => name === RESYNC_SWAP)?.run();
    expect(events).toContain('Swap');
    expect(events.at(-1)).toBe('finish');
  });

  it('keeps the full-resync callbacks optional for existing adapters', async () => {
    const existingAdapter = { ...adapter };
    delete existingAdapter.fullResync;
    const existingCases = createSyncConformanceTests(existingAdapter);

    expect(existingCases).toHaveLength(32);
    for (const testCase of existingCases) await testCase.run();
  });
});
