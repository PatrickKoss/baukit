import { dirname, join, relative } from 'node:path';
import { ESLint } from 'eslint';
import { compilerProblems } from './compiler-flags.js';
import { errorBoundaryProblems } from './error-boundary.js';
import { kinds } from './factories.js';
import { CODE_FILE, findPackage, isGenerated, readJson, trackedFiles } from './repository.js';
import { hasTanstackRouteRules } from './router-rules.js';
import { weakness } from './rule-strength.js';

const RAW_COLOR_RULE = '@baukit/ui-tokens/no-raw-color';
const QUERY_DEPS_RULE = '@tanstack/query/exhaustive-deps';
const TYPESCRIPT_FILE = /\.[cm]?tsx?$/;
const TSCONFIG_FILE = /(^|\/)tsconfig[^/]*\.json$/;
const UNUSED_DIRECTIVE_LEVEL = 2;
/** typescript-eslint cannot parse such a file with type information either. */
const UNCOMPILED =
  "no tsconfig includes the file; add it to the package tsconfig's `include`, as the templates do with `*.config.ts`";
/** A workspace root may leave its packages to their own scripts. Other flags could hide files. */
const LINTS_EVERYTHING = /\beslint \.( --ignore-pattern 'packages\/\*\*')? --max-warnings=0($| &&)/;

/** Which factory the package in `directory` should use. */
function packageKind(directory, { dependencies = {} }) {
  if (readJson(join(directory, 'manifest.json'))?.manifest_version !== undefined)
    return 'extension';
  if ('expo' in dependencies || 'react-native' in dependencies) return 'mobileApp';
  return 'react-dom' in dependencies ? 'webApp' : 'library';
}

/** The shared config a file must match, computed where the file's own config lives. */
class SharedConfigs {
  #configs = new Map();

  async rulesFor(path, kind, directory, options) {
    const key = `${kind}:${directory}:${JSON.stringify(options)}`;
    const eslint =
      this.#configs.get(key) ??
      new ESLint({
        cwd: directory,
        overrideConfigFile: true,
        overrideConfig: kinds[kind]({ ...options, root: directory }),
      });
    this.#configs.set(key, eslint);
    const config = await eslint.calculateConfigForFile(path);
    return config?.rules ?? {};
  }
}

/** The config ESLint applies to `path`, or the reason it cannot load it. */
async function effectiveConfig(eslint, path) {
  try {
    return { config: await eslint.calculateConfigForFile(path) };
  } catch (error) {
    if (error.messageTemplate === 'config-file-missing') return { config: undefined };
    const [reason] = String(error.message).split('\n');
    return { problem: `cannot load its ESLint config, install its package first: ${reason}` };
  }
}

/**
 * The factory options a product config passed, read back from the rules they set. `rule-strength.js`
 * checks that `tokenFiles` names files, not globs. A file with the TanStack route options is held to
 * the config `tanstackRouteFiles` gives a route file.
 */
function factoryOptions(rules) {
  const tokenFiles = rules[RAW_COLOR_RULE]?.[1]?.allowedFiles;
  const stableQueryDeps = rules[QUERY_DEPS_RULE]?.[1]?.allowlist;
  return {
    ...(tokenFiles === undefined ? {} : { tokenFiles }),
    ...(stableQueryDeps === undefined ? {} : { stableQueryDeps }),
    ...(hasTanstackRouteRules(rules) ? { tanstackRouteFiles: ['**/*'] } : {}),
  };
}

function missingRules(actual, required) {
  return Object.keys(required).filter((rule) => required[rule][0] > 0 && !(rule in actual));
}

async function lintProblems({ eslint, shared }, path, kind) {
  const { config: actual, problem } = await effectiveConfig(eslint, path);
  if (problem !== undefined) return [problem];
  if (actual?.rules === undefined) return ['no lint config covers the file, or it is ignored'];
  const directory = dirname(await eslint.findConfigFile(path));
  const required = await shared.rulesFor(path, kind, directory, factoryOptions(actual.rules));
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
  const uncompiled = TYPESCRIPT_FILE.test(path) ? [UNCOMPILED] : [];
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
  findings.push(...errorBoundaryProblems(root, tracked, packageKind));
  return findings.map(({ path, problem }) => ({ file: relative(root, path), problem }));
}
