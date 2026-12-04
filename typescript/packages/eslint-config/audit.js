import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
import { dirname, join, relative } from 'node:path';
import { ESLint } from 'eslint';
import { compilerProblems } from './compiler-flags.js';
import { kinds } from './factories.js';
import { weakness } from './rule-strength.js';

const CODE_FILE = /\.[cm]?[jt]sx?$/;
const TYPESCRIPT_FILE = /\.[cm]?tsx?$/;
const TSCONFIG_FILE = /(^|\/)tsconfig[^/]*\.json$/;
const GENERATED_MARKER = /@generated\b/;
const MARKER_LINES = 5;
const UNUSED_DIRECTIVE_LEVEL = 2;
/** A workspace root may leave its packages to their own scripts. Other flags could hide files. */
const LINTS_EVERYTHING = /\beslint \.( --ignore-pattern 'packages\/\*\*')? --max-warnings=0($| &&)/;

function trackedFiles(root, paths) {
  const options = { cwd: root, encoding: 'utf8', maxBuffer: Infinity };
  return execFileSync('git', ['ls-files', '-z', '--', ...paths], options)
    .split('\0')
    .filter((file) => file !== '' && existsSync(join(root, file)));
}

function isGenerated(path) {
  const head = readFileSync(path, 'utf8').split('\n', MARKER_LINES).join('\n');
  return GENERATED_MARKER.test(head);
}

function readJson(path) {
  return existsSync(path) ? JSON.parse(readFileSync(path, 'utf8')) : undefined;
}

/** Which factory the package in `directory` should use. */
function packageKind(directory, { dependencies = {} }) {
  if (readJson(join(directory, 'manifest.json'))?.manifest_version !== undefined)
    return 'extension';
  if ('expo' in dependencies || 'react-native' in dependencies) return 'mobileApp';
  return 'react-dom' in dependencies ? 'webApp' : 'library';
}

/** The nearest package of a file. A manifest without scripts only sets the module type. */
function findPackage(root, directory) {
  const manifest = readJson(join(directory, 'package.json'));
  if (manifest?.scripts !== undefined) return { directory, manifest };
  return directory === root
    ? { directory, manifest: undefined }
    : findPackage(root, dirname(directory));
}

/** The shared config a file must match, computed where the file's own config lives. */
class SharedConfigs {
  #configs = new Map();

  async rulesFor(path, kind, directory) {
    const key = `${kind}:${directory}`;
    const eslint =
      this.#configs.get(key) ??
      new ESLint({
        cwd: directory,
        overrideConfigFile: true,
        overrideConfig: kinds[kind]({ root: directory }),
      });
    this.#configs.set(key, eslint);
    const config = await eslint.calculateConfigForFile(path);
    return config?.rules ?? {};
  }
}

async function effectiveConfig(eslint, path) {
  try {
    return await eslint.calculateConfigForFile(path);
  } catch (error) {
    if (error.messageTemplate === 'config-file-missing') return undefined;
    throw new Error(`cannot load the ESLint config of ${path}; install its package first`, {
      cause: error,
    });
  }
}

function missingRules(actual, required) {
  return Object.keys(required).filter((rule) => required[rule][0] > 0 && !(rule in actual));
}

async function lintProblems({ eslint, shared }, path, kind) {
  const actual = await effectiveConfig(eslint, path);
  if (actual?.rules === undefined) return ['no lint config covers the file, or it is ignored'];
  const required = await shared.rulesFor(path, kind, dirname(await eslint.findConfigFile(path)));
  const missing = missingRules(actual.rules, required);
  return [
    ...(missing.length > 0 ? [`lint rules are missing: ${missing.join(', ')}`] : []),
    ...Object.entries(required)
      .filter(([rule]) => rule in actual.rules)
      .map(([rule, setting]) => weakness(rule, actual.rules[rule], setting))
      .filter((problem) => problem !== undefined),
    ...(actual.linterOptions?.reportUnusedDisableDirectives === UNUSED_DIRECTIVE_LEVEL
      ? []
      : ['unused eslint-disable directives are not errors']),
  ];
}

/** Lints the files no package script lints, such as scripts at the repository root. */
async function lintUnowned(eslint, paths) {
  if (paths.length === 0) return [];
  const results = await eslint.lintFiles(paths);
  return results.flatMap(({ filePath, messages }) =>
    messages.map(({ line, message, ruleId }) => ({
      path: filePath,
      problem: `line ${line}: ${message} (${ruleId})`,
    })),
  );
}

function scriptProblems(root, { directory, manifest }) {
  if (manifest === undefined) return [];
  const linted = Object.values(manifest.scripts).some((script) => LINTS_EVERYTHING.test(script));
  const name = relative(root, join(directory, 'package.json'));
  return linted ? [] : [`no script in ${name} runs \`eslint . --max-warnings=0\``];
}

async function fileProblems(context, path, owner) {
  const kind = packageKind(owner.directory, owner.manifest ?? {});
  const uncompiled = TYPESCRIPT_FILE.test(path) ? ['no tsconfig includes the file'] : [];
  return [
    ...(await lintProblems(context, path, kind)),
    ...(context.compiled.get(path) ?? uncompiled),
    ...scriptProblems(context.root, owner),
  ];
}

/** Files in `paths` whose lint config or compiler flags are weaker than the shared ones. */
export async function audit(root, paths) {
  const tracked = trackedFiles(root, paths);
  const tsconfigs = tracked.filter((file) => TSCONFIG_FILE.test(file));
  const eslint = new ESLint({ cwd: root });
  const context = {
    root,
    eslint,
    shared: new SharedConfigs(),
    compiled: compilerProblems(root, tsconfigs),
  };
  const findings = [];
  const unowned = [];
  for (const file of tracked.filter((name) => CODE_FILE.test(name))) {
    const path = join(root, file);
    if (isGenerated(path)) continue;
    const owner = findPackage(root, dirname(path));
    const problems = await fileProblems(context, path, owner);
    findings.push(...problems.map((problem) => ({ path, problem })));
    if (owner.manifest === undefined && problems.length === 0) unowned.push(path);
  }
  findings.push(...(await lintUnowned(eslint, unowned)));
  return findings.map(({ path, problem }) => ({ file: relative(root, path), problem }));
}
