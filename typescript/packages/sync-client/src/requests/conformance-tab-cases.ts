import {
  assert,
  assertEqual,
  ConformanceApp,
  scenario,
  type ConformanceWorld,
  type Scenario,
} from './conformance-world.js';

/** Two queues over one open partition, as two screens or two tabs have them. */
async function openTwo(world: ConformanceWorld): Promise<[ConformanceApp, ConformanceApp]> {
  const first = await world.openApp();
  const second = new ConformanceApp(world, first.store, {});
  await second.ready();
  return [first, second];
}

function signal(): { readonly reached: Promise<void>; readonly reach: () => void } {
  let reach: () => void = () => undefined;
  const reached = new Promise<void>((resolve) => {
    reach = resolve;
  });
  return { reached, reach };
}

export const tabCases: readonly [string, Scenario][] = [
  scenario('sends each request once when two queues run at the same time', async (world) => {
    const [first, second] = await openTwo(world);
    for (const text of ['one', 'two', 'three']) await first.add(text);
    const errors = await Promise.all([first.run(), second.run()]);
    assertEqual(errors, [undefined, undefined], 'the rejections');
    assertEqual(world.server.posts.length, 3, 'the number of sent requests');
    assertEqual(first.sent.length + second.sent.length, 3, 'the number of onSent calls');
    await second.queue.close();
    await first.stop();
  }),
  scenario('lets another queue finish when the sending one closes in the middle', async (world) => {
    const [first, second] = await openTwo(world);
    for (const text of ['one', 'two', 'three']) await first.add(text);
    const sending = signal();
    world.server.next((commit) => {
      commit();
      sending.reach();
      return new Promise<Response>(() => undefined);
    });
    const firstRun = first.run();
    await sending.reached;
    const secondRun = second.run();
    await first.queue.close();
    assert((await firstRun) !== undefined, 'the closed queue finished its run');
    assertEqual(await secondRun, undefined, 'the rejection of the other run');
    assertEqual(world.server.effects.length, 3, 'the number of effects');
    assertEqual(second.states(), [], 'the list');
    await second.stop();
  }),
  scenario('shows another queue what changed', async (world) => {
    const [first, second] = await openTwo(world);
    const changed = signal();
    const stop = second.queue.subscribe(changed.reach);
    await first.add('one');
    await changed.reached;
    stop();
    assertEqual(second.states(), ['waiting'], 'the list');
    await second.queue.close();
    await first.stop();
  }),
];
