import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative } from 'node:path';
import { after, describe, it } from 'node:test';
import { audit } from './audit.js';
import { errorBoundaryProblems } from './error-boundary.js';

const roots = [];
const kindOf = (_directory, { kind }) => kind;

function problemsOf(kind, files) {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'error-boundary-')));
  roots.push(root);
  const manifest = JSON.stringify({ kind, scripts: {} });
  for (const [file, content] of Object.entries({ 'package.json': manifest, ...files })) {
    mkdirSync(dirname(join(root, file)), { recursive: true });
    writeFileSync(join(root, file), content);
  }
  return errorBoundaryProblems(root, Object.keys(files), kindOf).map(({ path }) =>
    relative(root, path),
  );
}

const telemetry = (kind) => `import { AppErrorBoundary } from '@baukit/telemetry-${kind}';\n`;
const shell = `${telemetry('native')}
export function AppShell({ children }) {
  if (children === null) return <Spinner />;
  return <Theme><AppErrorBoundary><Banner />{children}</AppErrorBoundary></Theme>;
}
`;

after(() => {
  for (const root of roots) rmSync(root, { recursive: true });
});

describe('mobile root', () => {
  const layout = (body, head = '') => ({
    'app/_layout.tsx': `${head}import { AppShell } from '../src/app-shell';
export default function RootLayout() { return ${body}; }
`,
    'src/app-shell.tsx': shell,
  });

  it('accepts a boundary in a component the layout renders', () => {
    assert.deepEqual(problemsOf('mobileApp', layout('<AppShell><Stack /></AppShell>')), []);
    const gate = `function Gate() { return <AppShell><Stack /></AppShell>; }\n`;
    const nested = layout('<AuthProvider><Gate /></AuthProvider>', gate);
    assert.deepEqual(problemsOf('mobileApp', nested), []);
  });

  it('reports a layout without a boundary around everything', () => {
    assert.deepEqual(problemsOf('mobileApp', layout('<Stack />')), ['app/_layout.tsx']);
    const beside = layout('<View><Header /><AppShell /></View>');
    assert.deepEqual(problemsOf('mobileApp', beside), ['app/_layout.tsx']);
  });

  it('follows barrels, wrapped exports and src/app', () => {
    const files = {
      'src/app/_layout.tsx': `import { AppShell } from '../shell';
function RootLayout() { return <AppShell />; }
export default wrap(RootLayout);
`,
      'src/shell/index.ts': "export * from './app-shell';\n",
      'src/shell/app-shell.tsx': shell,
    };
    assert.deepEqual(problemsOf('mobileApp', files), []);
  });

  it('ignores a component of the same name from elsewhere', () => {
    const other = layout('<AppErrorBoundary />', "import { AppErrorBoundary } from 'other';\n");
    assert.deepEqual(problemsOf('mobileApp', other), ['app/_layout.tsx']);
  });
});

describe('web root', () => {
  const failure = 'root.render(<ConfigFailure />);\n';

  it('accepts one protected render beside a config failure', () => {
    const app = `${telemetry('web')}root.render(<StrictMode><AppErrorBoundary><App /></AppErrorBoundary></StrictMode>);\n`;
    assert.deepEqual(problemsOf('webApp', { 'src/main.tsx': failure, 'src/boot.tsx': app }), []);
  });

  it('reports an app that renders without a boundary', () => {
    const inTest = `${telemetry('web')}root.render(<AppErrorBoundary />);\n`;
    const files = { 'src/main.tsx': failure, 'src/main.test.tsx': inTest };
    assert.deepEqual(problemsOf('webApp', files), ['src/main.tsx']);
  });

  it('leaves packages without a root and libraries alone', () => {
    assert.deepEqual(problemsOf('webApp', { 'src/view.tsx': 'export const view = <p />;\n' }), []);
    assert.deepEqual(problemsOf('library', { 'src/main.tsx': failure }), []);
  });
});

it('is part of the audit', async () => {
  const root = realpathSync(mkdtempSync(join(tmpdir(), 'error-boundary-')));
  roots.push(root);
  const manifest = { scripts: {}, dependencies: { expo: '57' } };
  mkdirSync(join(root, 'app'));
  writeFileSync(join(root, 'package.json'), JSON.stringify(manifest));
  writeFileSync(join(root, 'app/_layout.tsx'), 'export default () => <Stack />;\n');
  execFileSync('git', ['init', '-q'], { cwd: root });
  execFileSync('git', ['add', '-A'], { cwd: root });

  const problems = (await audit(root, ['.'])).map(({ problem }) => problem);
  assert.ok(
    problems.includes(
      'the app root does not render AppErrorBoundary from @baukit/telemetry-native',
    ),
  );
});
