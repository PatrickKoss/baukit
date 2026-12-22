import { act, screen } from '@testing-library/react-native';
import { router } from 'expo-router';

import { start, tap } from './test-support/expo-native.js';
import { VisitModel, type Step } from './test-support/visit-model.js';

const WALKS = 30;
const STEPS = 10;
/** A walk takes 0.15 s, and up to 0.9 s on a busy machine. Only a walk that hangs needs this long. */
const WALK_TIMEOUT_MS = 30_000;

const STARTS = ['/', '/library', '/library?filter=open', '/library/7', '/plans?q=1', '/orders'];
const HREFS = [
  '/',
  '/library',
  '/library?filter=open',
  '/library?q=2',
  '/library/7',
  '/library/7?q=1',
  '/library/8',
  '/orders',
  '/orders/gift',
  '/plans',
  '/plans?q=1',
];
const SECTIONS: Record<string, string> = { '/': 'index', library: 'library', '/plans': 'plans' };
const PARENTS: Record<string, string> = {
  '/library/7': '/library',
  '/library/8': '/library',
  '/orders/gift': '/library',
};

/** Numbers from 0 to 1 that are the same for the same seed (mulberry32). */
function randomNumbers(seed: number): () => number {
  let state = seed;
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let mixed = Math.imul(state ^ (state >>> 15), 1 | state);
    mixed = (mixed + Math.imul(mixed ^ (mixed >>> 7), 61 | mixed)) ^ mixed;
    return ((mixed ^ (mixed >>> 14)) >>> 0) / 2 ** 32;
  };
}

function chooser(seed: number) {
  const random = randomNumbers(seed);
  return <Item,>(items: readonly Item[]): Item => {
    const item = items[Math.floor(random() * items.length)];
    if (item === undefined) throw new Error('Nothing to choose from.');
    return item;
  };
}

function nextStep(choose: ReturnType<typeof chooser>, shown: string): Step {
  const type = choose([
    'navigate',
    'navigate',
    'push',
    'replace',
    'replace',
    'up',
    'press',
    'filter',
    'back',
  ] as const);
  switch (type) {
    case 'up':
      return { type, href: PARENTS[shown.split(' ')[0] ?? ''] ?? '/' };
    case 'press':
      return { type, section: choose(Object.keys(SECTIONS)) };
    case 'filter':
      return { type, q: choose(['1', '2']) };
    case 'back':
      return { type };
    default:
      return { type, href: choose(HREFS) };
  }
}

async function take(step: Step): Promise<void> {
  switch (step.type) {
    case 'up':
      await tap('Up');
      return;
    case 'press':
      await tap(`Section ${SECTIONS[step.section] ?? ''}`);
      await act(() => {
        jest.runOnlyPendingTimers();
      });
      return;
    case 'filter':
      await act(() => {
        router.setParams({ q: step.q });
      });
      return;
    case 'back':
      if (router.canGoBack())
        await act(() => {
          router.back();
        });
      return;
    case 'navigate':
      await act(() => {
        router.navigate(step.href);
      });
      return;
    case 'push':
      await act(() => {
        router.push(step.href);
      });
      return;
    case 'replace':
      await act(() => {
        router.replace(step.href);
      });
  }
}

const shownAddress = () => String(screen.getAllByTestId('address').at(-1)?.props['children']);

async function walk(seed: number): Promise<void> {
  const choose = chooser(seed);
  const first = choose(STARTS);
  const model = new VisitModel(first);
  await start(first, /./);
  const log = [`start ${first}`];
  const fail = (reason: string) => {
    throw new Error([`Walk ${String(seed)}`, ...log, reason].join('\n'));
  };
  const follow = async (step: Step) => {
    const before = model.shown;
    const leads = step.type === 'back' && model.canGoBack && !model.popsStack;
    model.take(step);
    await take(step);
    const expected = `${model.shown}, canGoBack ${String(model.canGoBack)}`;
    const seen = `${shownAddress()}, canGoBack ${String(router.canGoBack())}`;
    log.push(`${Object.values(step).join(' ')} -> ${expected}`);
    if (seen !== expected) fail(`but saw ${seen}`);
    if (leads && model.shown === before) fail('Back showed the same screen');
  };
  for (let count = 0; count < STEPS; count += 1) await follow(nextStep(choose, model.shown));
  while (model.canGoBack) await follow({ type: 'back' });
}

it.each(Array.from({ length: WALKS }, (_, index) => index + 1))(
  'shows what the user saw, in reverse, on random walk %i',
  walk,
  WALK_TIMEOUT_MS,
);
