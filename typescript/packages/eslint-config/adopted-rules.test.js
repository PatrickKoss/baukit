import assert from 'node:assert/strict';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { after, describe, it } from 'node:test';
import { ESLint } from 'eslint';
import tseslint from 'typescript-eslint';
import { reactQueryRules } from './adopted-rules.js';

const root = mkdtempSync(join(tmpdir(), 'adopted-rules-'));
writeFileSync(
  join(root, 'package.json'),
  JSON.stringify({ dependencies: { '@tanstack/react-query': '5.0.0' } }),
);

after(() => rmSync(root, { recursive: true }));

const query = `import { useQuery } from '@tanstack/react-query';
import { type ApiClient, loadEntries } from './api';
export function useEntries(client: ApiClient, id: string) {
  return useQuery({ queryKey: ['entries', id], queryFn: () => loadEntries(client, id) });
}
`;

async function queryDepsProblems(stableQueryDeps) {
  const eslint = new ESLint({
    overrideConfigFile: true,
    overrideConfig: [...tseslint.configs.recommended, ...reactQueryRules(root, stableQueryDeps)],
  });
  const [result] = await eslint.lintText(query, { filePath: 'src/entries.ts' });
  return result.messages
    .map(({ ruleId }) => ruleId)
    .filter((ruleId) => ruleId === '@tanstack/query/exhaustive-deps');
}

describe('reactQueryRules', () => {
  it('reports an injected client missing from the query key', async () => {
    assert.deepEqual(await queryDepsProblems(undefined), ['@tanstack/query/exhaustive-deps']);
  });

  it('accepts an injected client whose type is a stable query dep', async () => {
    assert.deepEqual(await queryDepsProblems({ types: ['ApiClient'] }), []);
  });
});
