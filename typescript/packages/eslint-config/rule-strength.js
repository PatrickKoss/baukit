import { isDeepStrictEqual } from 'node:util';

const LIMIT_RULES = new Set([
  'complexity',
  'max-depth',
  'max-lines',
  'max-lines-per-function',
  'max-params',
]);
const RAW_COLOR_RULE = '@baukit/ui-tokens/no-raw-color';

function limit(option) {
  return typeof option === 'object' ? option : { max: option };
}

function limitHolds(actual, required) {
  const { max, ...relaxations } = limit(actual);
  const allowed = limit(required);
  return (
    max <= allowed.max &&
    Object.entries(relaxations).every(([key, value]) => value === false || value === allowed[key])
  );
}

/** A product names its token files; a glob or another option would let colors into app code. */
function onlyNamesTokenFiles({ allowedFiles = [], ...rest } = {}) {
  return Object.keys(rest).length === 0 && allowedFiles.every((file) => !/[*?]/.test(file));
}

function optionsHold(rule, actual, required) {
  if (rule === RAW_COLOR_RULE) return onlyNamesTokenFiles(actual[0]);
  if (LIMIT_RULES.has(rule)) return limitHolds(actual[0], required[0]);
  return isDeepStrictEqual(actual, required);
}

/** Why the setting `actual` enforces less than `required`, or `undefined` when it does not. */
export function weakness(rule, actual, required) {
  const [requiredLevel, ...requiredOptions] = required;
  if (requiredLevel === 0) return undefined;
  const [level, ...options] = actual;
  if (level < requiredLevel) return `lint rule ${rule} is off or weaker than the shared config`;
  return optionsHold(rule, options, requiredOptions)
    ? undefined
    : `lint rule ${rule} has weaker options than the shared config`;
}
