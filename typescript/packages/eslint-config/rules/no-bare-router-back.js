import { ancestor, findVariable, isFunction, propertyName, some, unwrap } from './ast.js';
import { expoRouterName } from './expo-router.js';

const isUseRouter = (sourceCode, node) => {
  const call = unwrap(node);
  return (
    call?.type === 'CallExpression' &&
    call.callee.type === 'Identifier' &&
    expoRouterName(sourceCode, call.callee) === 'useRouter'
  );
};

const asksForHistory = (node) => node.type === 'Identifier' && node.name === 'canGoBack';

export default {
  meta: {
    type: 'problem',
    docs: {
      description: 'Disallow `router.back()` without a screen to open when there is no history',
    },
    messages: {
      fallback:
        'After a deep link there is no screen to go back to, and this button does nothing. Use `useGoBack(parent)` from `@baukit/navigation/expo-router`.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;

    const isRouter = (node) => {
      const object = unwrap(node);
      if (object.type !== 'Identifier') return isUseRouter(sourceCode, object);
      if (expoRouterName(sourceCode, object) === 'router') return true;
      const [definition] = findVariable(sourceCode, object)?.defs ?? [];
      return definition?.type === 'Variable' && isUseRouter(sourceCode, definition.node.init);
    };
    const hasFallback = (node) =>
      ancestor(node, (parent) => isFunction(parent) && some(sourceCode, parent, asksForHistory)) !==
      undefined;

    return {
      MemberExpression(node) {
        if (propertyName(node) === 'back' && isRouter(node.object) && !hasFallback(node)) {
          context.report({ node, messageId: 'fallback' });
        }
      },
      'VariableDeclarator > ObjectPattern > Property[key.name="back"]'(node) {
        const { init } = node.parent.parent;
        if (isUseRouter(sourceCode, init) && !hasFallback(node)) {
          context.report({ node, messageId: 'fallback' });
        }
      },
    };
  },
};
