import { basename, join } from 'node:path';
import process from 'node:process';

interface GateReports {
  readonly reporters?: string[];
  readonly outputFile?: Record<string, string>;
}

export function gateReports(suite: string): GateReports {
  const directory = process.env['BAUKIT_GATE_TEST_REPORT_DIR'];
  if (directory === undefined || directory === '') {
    return {};
  }
  const name = (process.env['npm_package_name'] ?? basename(process.cwd()))
    .replace(/[^\w.-]+/g, '-')
    .replace(/^-+/, '');
  return {
    reporters: ['default', 'junit'],
    outputFile: { junit: join(directory, `vitest-${name}-${suite}.xml`) },
  };
}
