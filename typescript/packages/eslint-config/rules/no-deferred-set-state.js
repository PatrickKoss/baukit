import {
  ancestor,
  findVariable,
  isCallTo,
  isFunction,
  isStateUpdate,
  propertyName,
  some,
} from './ast.js';

/** The callback of `queueMicrotask(f)` and `Promise.resolve().then(f)`. */
function deferredCallback({ arguments: [callback], callee }) {
  if (callee.type === 'Identifier') return callee.name === 'queueMicrotask' ? callback : undefined;
  if (propertyName(callee) !== 'then') return undefined;
  const { object } = callee;
  const isEmptyPromise =
    isCallTo(object, 'resolve') &&
    object.arguments.length === 0 &&
    object.callee.object?.name === 'Promise';
  return isEmptyPromise ? callback : undefined;
}

/** The function behind `f`, also when `useCallback` wraps it. */
function functionOf(sourceCode, node) {
  if (isFunction(node)) return node;
  if (isCallTo(node, 'useCallback')) return functionOf(sourceCode, node.arguments[0]);
  if (node?.type !== 'Identifier') return undefined;
  const definition = findVariable(sourceCode, node)?.defs[0]?.node;
  return isFunction(definition) ? definition : functionOf(sourceCode, definition?.init);
}

const isEffect = ({ callee }) => /^use\w*Effect$/.test(callee?.name ?? propertyName(callee));

const isSetter = (node) => node?.type === 'Identifier' && /^set[A-Z]/.test(node.name);

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow setting state in a microtask of an effect' },
    messages: {
      deferred:
        "The microtask only hides this state update from `react-hooks/set-state-in-effect`. Load data with `useAsyncData` from `@baukit/async/react`, read a store with `useSyncExternalStore`, or compute the value while rendering. If the microtask keeps StrictMode from disposing a resource the second run still needs, create the resource inside the effect and dispose it in that effect's cleanup, so each run owns its own.",
    },
    schema: [],
  },
  create: (context) => ({
    CallExpression(node) {
      const callback = deferredCallback(node);
      if (callback === undefined || ancestor(node, isEffect) === undefined) return;
      const body = functionOf(context.sourceCode, callback);
      if (isSetter(callback) || (body && some(context.sourceCode, body.body, isStateUpdate))) {
        context.report({ node, messageId: 'deferred' });
      }
    },
  }),
};
