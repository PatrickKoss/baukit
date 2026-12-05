import { ancestor, isCallTo, isFunction, propertyName, some } from './ast.js';

/** Calls that fail the test when the code does not throw, or prove elsewhere that it does. */
const FAILS = new Set(['assertions', 'fail', 'hasAssertions', 'rejects', 'unreachable']);

const isExpect = (node) => isCallTo(node, 'expect') && node.callee.type === 'Identifier';

const failsWithoutError = (node) =>
  node.type === 'ThrowStatement' ||
  isCallTo(node, 'fail') ||
  FAILS.has(propertyName(node)) ||
  /^toThrow/.test(propertyName(node) ?? '');

/** An error the `catch` stores can be checked after it. */
const storesError = (node) => node.type === 'AssignmentExpression';

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow tests that only check something when the code throws' },
    messages: {
      passes:
        'This test passes when the code stops throwing. Use `expect(...).toThrow` or `expect(...).rejects`.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;
    return {
      CatchClause(node) {
        const { block } = node.parent;
        const test = ancestor(node, (parent) => isFunction(parent) || parent.type === 'Program');
        if (
          some(sourceCode, node.body, isExpect) &&
          !some(sourceCode, node.body, storesError) &&
          !some(sourceCode, block, isExpect) &&
          !some(sourceCode, test, failsWithoutError, (child) => child === node)
        ) {
          context.report({ node, messageId: 'passes' });
        }
      },
    };
  },
};
