import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { dirname, join } from 'node:path';
import { test } from 'node:test';

const require = createRequire(import.meta.url);
const { dropUsedStartLink } = require('../plugins/with-fresh-start-link.cjs');

function prebuildActivity() {
  const template = join(dirname(require.resolve('expo/package.json')), 'template.tgz');
  const file = 'package/android/app/src/main/java/com/helloworld/MainActivity.kt';
  return execFileSync('tar', ['-xzOf', template, file], { encoding: 'utf8' });
}

test('the activity drops a used link before React Native starts', () => {
  const lines = dropUsedStartLink(prebuildActivity())
    .split('\n')
    .map((line) => line.trim());
  const drop = lines.indexOf('dropUsedStartLink(savedInstanceState)');
  assert.ok(drop > lines.indexOf('override fun onCreate(savedInstanceState: Bundle?) {'));
  assert.equal(lines[drop + 1], 'super.onCreate(null)');
});

test('the activity keeps a link that arrives while it starts again', () => {
  const activity = dropUsedStartLink(prebuildActivity());
  assert.match(activity, /override fun onNewIntent\(intent: Intent\) \{\s+setIntent\(intent\)/u);
  assert.match(activity, /^import android\.content\.Intent$/mu);
});

test('a second prebuild changes nothing', () => {
  const activity = dropUsedStartLink(prebuildActivity());
  assert.equal(dropUsedStartLink(activity), activity);
});

test('an activity with its own onNewIntent stops the prebuild', () => {
  const activity = prebuildActivity().replace(
    /\}\s*$/u,
    '  override fun onNewIntent(intent: Intent) {}\n}\n',
  );
  assert.throws(() => dropUsedStartLink(activity), /by hand/u);
  assert.throws(() => dropUsedStartLink('class MainActivity : ReactActivity()'), /by hand/u);
});
