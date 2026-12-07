import assert from 'node:assert/strict';
import { test } from 'node:test';
import rule from './no-discarded-error.js';
import { testRule } from './rule-tester.js';

testRule('no-discarded-error', rule, {
  valid: [
    'try { run(); } catch (error) { setError(error); }',
    'try { run(); } catch (error) { report(error); setFailed(true); }',
    'try { run(); } catch { return undefined; }',
    'try { run(); } catch { setTimeout(run, 10); }',
    'load().catch((error) => { report(error); });',
    'load().catch(() => fallback);',
    'await ignoreFailure(load(), "the cache is optional");',
    'this.serial = result.catch(() => undefined);',
    'mutation.mutateAsync().catch(() => undefined);',
  ],
  invalid: [
    ['try { run(); } catch { setFailed(true); }', 'state'],
    ['try { run(); } catch (error) { if (active) setError("failed"); }', 'state'],
    ['load().catch(() => undefined);', 'ignored'],
    ['load().catch(() => null);', 'ignored'],
    ['load()?.catch(() => {});', 'ignored'],
    ['load().then(show).catch(() => { /* optional */ });', 'ignored'],
  ],
});

test('no-discarded-error names the handling it accepts', () => {
  assert.match(
    Object.values(rule.meta.messages).join(' '),
    /read the caught error: choose the user message from it/,
  );
});
