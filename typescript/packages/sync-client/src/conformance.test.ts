import { describe, expect, it } from 'vitest';
import { createSyncConformanceTests } from '@baukit/sync-client/conformance';
import { TraceRun, traceSinkFromEnv } from '@baukit/trace-validation';

import { type SyncConformanceTraceRecord, traceSyncConformance } from './conformance.js';
import { adapterWith, type FakeAdapter, type FakeDefect } from './test-support/conformance-fake.js';

const BEHIND_EDIT = 'a refused edit from a clock behind the pulled row gives way to that row';
const BEHIND_DELETION =
  'a refused deletion from a clock behind the pulled row brings that row back';
const PULLED_NEWER_ROW = 'a refused edit gives way to a newer row pulled before the push';
const PULLED_TOMBSTONE = 'a refused edit gives way to a tombstone pulled before the push';
const SAME_REVISION = 'a refused edit takes the server row at the revision the client already has';

const OLDER_REJECTION = 'an older rejected submission cannot replace a newer pending value';
const LOST_ANSWER = 'a newer server row arrives when the answer to a push was lost';

const adapter = adapterWith();

async function failingCases(tested: FakeAdapter): Promise<string[]> {
  const failed: string[] = [];
  for (const testCase of createSyncConformanceTests(tested)) {
    await testCase.run().catch(() => failed.push(testCase.name));
  }
  return failed;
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
    ['hides a newer row behind a pending edit', ['pending edit hides a newer row'], [LOST_ANSWER]],
    [
      'settles a refused edit without the server row',
      ['refusal settles without the server row'],
      [BEHIND_EDIT, BEHIND_DELETION, SAME_REVISION],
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
      [SAME_REVISION],
    ],
    [
      'waits with the reset until every refused edit is resolved',
      ['recorded refusal blocks the reset'],
      ['an unresolved refused edit does not block a full resync'],
    ],
  ])('rejects an adapter that %s', async (_, defects, caseNames) => {
    expect(await failingCases(adapterWith(new Set(defects)))).toEqual(caseNames);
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

  it('keeps the full-resync callbacks optional for existing adapters', async () => {
    const existingAdapter = { ...adapter };
    delete existingAdapter.fullResync;
    const existingCases = createSyncConformanceTests(existingAdapter);

    expect(existingCases).toHaveLength(21);
    for (const testCase of existingCases) await testCase.run();
  });
});
