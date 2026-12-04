#!/usr/bin/env node
import { audit } from './audit.js';
import { repositoryRoot } from './repository.js';

const MAX_FILES_SHOWN = 5;

const paths = process.argv.slice(2);
const findings = await audit(repositoryRoot(), paths.length === 0 ? ['.'] : paths);

for (const [problem, group] of Map.groupBy(findings, (finding) => finding.problem)) {
  const files = group.slice(0, MAX_FILES_SHOWN).map(({ file }) => `  ${file}`);
  const hidden = group.length - files.length;
  console.error([problem, ...files, ...(hidden > 0 ? [`  and ${hidden} more`] : [])].join('\n'));
}
if (findings.length > 0) {
  console.error(`baukit-lint-audit: ${findings.length} findings`);
  process.exitCode = 1;
}
