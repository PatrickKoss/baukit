const FUNCTIONS = new Set(['ArrowFunctionExpression', 'FunctionDeclaration', 'FunctionExpression']);
const WRAPPERS = new Set([
  'ChainExpression',
  'TSAsExpression',
  'TSNonNullExpression',
  'TSSatisfiesExpression',
]);
const TIMERS = new Set(['setImmediate', 'setInterval', 'setTimeout']);

export const isFunction = (node) => FUNCTIONS.has(node?.type);

/** The expression without type assertions and the node that wraps an optional chain. */
export function unwrap(node) {
  return WRAPPERS.has(node?.type) ? unwrap(node.expression) : node;
}

/** The name of `object.name` and `object['name']`, or `undefined`. */
export function propertyName(node) {
  if (node?.type !== 'MemberExpression') return undefined;
  return node.computed ? node.property.value : node.property.name;
}

export const isCallTo = (node, name) =>
  node?.type === 'CallExpression' &&
  (node.callee.type === 'Identifier' ? node.callee.name : propertyName(node.callee)) === name;

export const isNullish = (node) =>
  (node?.type === 'Literal' && node.value === null) ||
  (node?.type === 'Identifier' && node.name === 'undefined') ||
  (node?.type === 'UnaryExpression' && node.operator === 'void');

/** Whether `node` is a call to a React state setter, going by its name. */
export const isStateUpdate = (node) =>
  node.type === 'CallExpression' &&
  node.callee.type === 'Identifier' &&
  /^set[A-Z]/.test(node.callee.name) &&
  !TIMERS.has(node.callee.name);

/** Whether `node` or a node below it matches. `skip` names subtrees to leave out. */
export function some(sourceCode, node, matches, skip = () => false) {
  if (matches(node)) return true;
  return (sourceCode.visitorKeys[node.type] ?? [])
    .flatMap((key) => node[key] ?? [])
    .some((child) => !skip(child) && some(sourceCode, child, matches, skip));
}

export function ancestor(node, matches) {
  for (let parent = node.parent; parent; parent = parent.parent) {
    if (matches(parent)) return parent;
  }
  return undefined;
}

export function findVariable(sourceCode, identifier) {
  for (let scope = sourceCode.getScope(identifier); scope; scope = scope.upper) {
    const variable = scope.set.get(identifier.name);
    if (variable !== undefined) return variable;
  }
  return undefined;
}

/** The value of a `const`, or `undefined` for a loop variable, a parameter, an import or a `let`. */
export function constantValue(sourceCode, identifier) {
  const definition = findVariable(sourceCode, identifier)?.defs[0];
  if (definition?.type !== 'Variable' || definition.parent.kind !== 'const') return undefined;
  const { id, init } = definition.node;
  return id.type === 'Identifier' && init !== null ? unwrap(init) : undefined;
}
