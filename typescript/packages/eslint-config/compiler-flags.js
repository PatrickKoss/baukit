import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import ts from 'typescript';

const STRICT_CONFIG = new URL('./tsconfig/strict.json', import.meta.url);
const requiredFlags = Object.keys(JSON.parse(readFileSync(STRICT_CONFIG, 'utf8')).compilerOptions);

/** Flags that `strict` turns on and a tsconfig can turn off again. */
const STRICT_FAMILY = [
  'alwaysStrict',
  'noImplicitAny',
  'noImplicitThis',
  'strictBindCallApply',
  'strictBuiltinIteratorReturn',
  'strictFunctionTypes',
  'strictNullChecks',
  'strictPropertyInitialization',
  'useUnknownInCatchVariables',
];

function missingFlags(options) {
  // TypeScript rejects ES module syntax under verbatimModuleSyntax when it emits CommonJS.
  const commonJs = options.module === ts.ModuleKind.CommonJS;
  return [
    ...requiredFlags.filter(
      (flag) => options[flag] !== true && !(commonJs && flag === 'verbatimModuleSyntax'),
    ),
    ...STRICT_FAMILY.filter((flag) => options[flag] === false),
  ];
}

function parse(path) {
  const { config } = ts.readConfigFile(path, ts.sys.readFile);
  return ts.parseJsonConfigFileContent(config ?? {}, ts.sys, dirname(path), undefined, path);
}

/** Maps each file that a tsconfig compiles to the problems of the tsconfigs that include it. */
export function compilerProblems(root, tsconfigs) {
  const problems = new Map();
  for (const tsconfig of tsconfigs) {
    const { fileNames, options } = parse(join(root, tsconfig));
    const missing = missingFlags(options);
    const found = missing.length > 0 ? [`${tsconfig} does not set ${missing.join(', ')}`] : [];
    for (const file of fileNames) {
      problems.set(file, [...(problems.get(file) ?? []), ...found]);
    }
  }
  return problems;
}
