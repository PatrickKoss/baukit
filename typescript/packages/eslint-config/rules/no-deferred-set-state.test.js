import assert from 'node:assert/strict';
import { test } from 'node:test';
import rule from './no-deferred-set-state.js';
import { testRule } from './rule-tester.js';

testRule('no-deferred-set-state', rule, {
  valid: [
    'useEffect(() => { void load().then(setUser); }, []);',
    'useEffect(() => { queueMicrotask(() => { input.focus(); }); }, []);',
    'useEffect(() => { void Promise.resolve(user).then(setUser); }, []);',
    'function save() { void Promise.resolve().then(() => { setSaved(true); }); }',
  ],
  invalid: [
    [
      'useEffect(() => { void Promise.resolve().then(() => { setOpen(true); }); }, []);',
      'deferred',
    ],
    ['useEffect(() => { queueMicrotask(() => { setOpen(true); }); }, []);', 'deferred'],
    ['useEffect(() => { void Promise.resolve().then(setOpen); }, []);', 'deferred'],
    [
      'const load = useCallback(async () => { setUser(await get()); }, []); useEffect(() => { void Promise.resolve().then(load); }, [load]);',
      'deferred',
    ],
    [
      'useLayoutEffect(() => { const update = () => { setState(store.state); }; void Promise.resolve().then(update); }, []);',
      'deferred',
    ],
  ],
});

test('no-deferred-set-state names the form for a resource StrictMode would dispose', () => {
  assert.match(rule.meta.messages.deferred, /create the resource inside the effect/);
});
