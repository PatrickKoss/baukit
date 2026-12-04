import { findVariable, isCallTo, isFunction, some, unwrap } from './ast.js';

/** The variable at the start of `next.items.push()`. */
function root(node) {
  const value = unwrap(node);
  if (value.type === 'MemberExpression') return root(value.object);
  return value.type === 'CallExpression' ? root(value.callee) : value;
}

/** A call whose result nobody uses, unless it changes a value that the updater made. */
function isSideEffect(sourceCode, updater, node) {
  if (node.type !== 'ExpressionStatement') return false;
  const { expression } = node;
  const call = unwrap(expression.operator === 'void' ? expression.argument : expression);
  if (call.type !== 'CallExpression') return false;
  const start = root(call.callee);
  const definition = start.type === 'Identifier' && findVariable(sourceCode, start)?.defs[0]?.name;
  return !(
    definition &&
    definition.range[0] >= updater.body.range[0] &&
    definition.range[1] <= updater.body.range[1]
  );
}

/** Whether `callee` is the second value of `useState()`. */
const isStateSetter = (sourceCode, callee) =>
  callee.type === 'Identifier' &&
  isCallTo(findVariable(sourceCode, callee)?.defs[0]?.node.init, 'useState');

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow side effects in a state updater' },
    messages: {
      effect:
        'React may run this updater twice, and the call with it. Compute the next state first, then set it and make the call next to it.',
    },
    schema: [],
  },
  create: (context) => ({
    CallExpression(node) {
      const [updater] = node.arguments;
      if (
        !isFunction(updater) ||
        isFunction(updater.body) ||
        !isStateSetter(context.sourceCode, node.callee)
      )
        return;
      const matches = (part) => isSideEffect(context.sourceCode, updater, part);
      if (some(context.sourceCode, updater.body, matches, isFunction)) {
        context.report({ node, messageId: 'effect' });
      }
    },
  }),
};
