import { findVariable, isCallTo, isFunction, unwrap } from './ast.js';

const isInFunction = (scope) => scope.variableScope.type === 'function';

/** Whether every render creates the function again. */
function isRecreated(sourceCode, node) {
  const value = unwrap(node);
  if (isFunction(value)) return true;
  if (value?.type === 'ConditionalExpression') {
    return [value.consequent, value.alternate].some((branch) => isRecreated(sourceCode, branch));
  }
  if (value?.type !== 'Identifier') return false;
  const variable = findVariable(sourceCode, value);
  if (variable === undefined || !isInFunction(variable.scope)) return false;
  return variable.defs.some(
    ({ type, node: definition }) =>
      type === 'FunctionName' ||
      (type === 'Variable' &&
        definition.id.type === 'Identifier' &&
        definition.init !== null &&
        isRecreated(sourceCode, definition.init)),
  );
}

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Require a stable function for `useAsyncData`' },
    messages: {
      unstable:
        '`useAsyncData` loads again for every new function, so this never stops loading. Wrap the function in `useCallback` or move it out of the component.',
    },
    schema: [],
  },
  create: (context) => ({
    CallExpression(node) {
      if (!isCallTo(node, 'useAsyncData') || node.arguments.length === 0) return;
      const [load] = node.arguments;
      if (isRecreated(context.sourceCode, load)) {
        context.report({ node: load, messageId: 'unstable' });
      }
    },
  }),
};
