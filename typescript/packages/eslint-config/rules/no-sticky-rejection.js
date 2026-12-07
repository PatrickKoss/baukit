import {
  ancestor,
  findVariable,
  isFunction,
  isNullish,
  propertyName,
  some,
  unwrap,
} from './ast.js';

/** Steps that happen once, so a second try would fail too. */
const ONE_SHOT = /^(close|destroy|dispose|handleCallback|shutdown|stop)/;

const isRejectionCall = (node) =>
  propertyName(node.callee) === 'catch' ||
  propertyName(node.callee) === 'finally' ||
  (propertyName(node.callee) === 'then' && node.arguments.length > 1);

/** Code that runs after a failure: a `catch` or `finally` block or a rejection handler. */
const runsAfterFailure = (node) =>
  ancestor(
    node,
    (parent) =>
      parent.type === 'CatchClause' ||
      (parent.type === 'CallExpression' && isRejectionCall(parent)) ||
      (parent.type === 'BlockStatement' && parent.parent.finalizer === parent),
  ) !== undefined;

/** The variable or class field declaration behind `name` or `this.name`. */
function declaration(sourceCode, node) {
  if (node.type === 'Identifier') return findVariable(sourceCode, node)?.defs[0]?.node;
  if (node.object.type !== 'ThisExpression') return undefined;
  const members = ancestor(node, ({ type }) => type === 'ClassBody')?.body ?? [];
  return members.find(({ key }) => key && sourceCode.getText(key) === propertyText(node));
}

const propertyText = ({ property }) =>
  property.type === 'PrivateIdentifier' ? `#${property.name}` : property.name;

/** Whether the value outlives the call that made it: a class field or a module variable. */
const isLongLived = (node) =>
  node?.type === 'PropertyDefinition' ||
  (node?.type === 'VariableDeclarator' && ancestor(node, isFunction) === undefined);

const isInSafeTry = (sourceCode, node) =>
  ancestor(
    node,
    ({ parent }) =>
      parent?.type === 'TryStatement' &&
      parent.handler !== null &&
      !some(sourceCode, parent.handler, ({ type }) => type === 'ThrowStatement'),
  ) !== undefined;

/** Whether the function in this file awaits only what it catches. */
function cannotReject(sourceCode, { callee }) {
  const body = callee && declaredFunction(sourceCode, callee);
  if (!isFunction(body) || !body.async) return false;
  return !some(
    sourceCode,
    body.body,
    (node) =>
      node.type === 'ThrowStatement' ||
      (node.type === 'AwaitExpression' && !isInSafeTry(sourceCode, node)),
  );
}

/** `this.machine.load()`: the other class decides whether the call can reject. */
const isCallOnField = ({ callee }) =>
  callee?.object?.type === 'MemberExpression' && callee.object.object.type === 'ThisExpression';

function declaredFunction(sourceCode, callee) {
  if (callee.type !== 'Identifier' && callee.type !== 'MemberExpression') return undefined;
  const found = declaration(sourceCode, callee);
  return found?.value ?? found?.init ?? found;
}

/** i18next passes a failed `init` to its callback, and the storage treats a failed read as empty. */
const NEVER_REJECTS = /^i18n\w*[^;]*\.init$|^HydratedAnalyticsStorage\.load$/;

/** The call that starts `load().then(f).then(g)`. */
function chainStart(node) {
  const call = unwrap(node);
  return propertyName(call.callee) === 'then' ? chainStart(call.callee.object) : call;
}

function isPromise(sourceCode, cache, value) {
  const annotation = cache.typeAnnotation ?? cache.id?.typeAnnotation;
  const isPromiseType = (node) => node.typeName?.name === 'Promise';
  return (
    value.type === 'ImportExpression' ||
    propertyName(value.callee) === 'then' ||
    (annotation ? some(sourceCode, annotation, isPromiseType) : false)
  );
}

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow caching a promise that keeps its rejection' },
    messages: {
      sticky:
        'A failed load stays cached here, so every later call fails too. Use `retryableOnce(load)` from `@baukit/async`.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;
    const caches = [];
    const resets = new Set();

    const neverRejects = (node) =>
      node.type === 'CallExpression' && NEVER_REJECTS.test(sourceCode.getText(node.callee));
    const isSafe = (value) =>
      isRejectionCall(value) ||
      some(sourceCode, value, neverRejects) ||
      isCallOnField(chainStart(value)) ||
      cannotReject(sourceCode, chainStart(value));
    const isOneShot = (node) => {
      const method = ancestor(node, isFunction);
      return ONE_SHOT.test(method?.parent.key?.name ?? method?.id?.name);
    };
    return {
      AssignmentExpression(node) {
        const { left, operator, right } = node;
        if (left.type !== 'Identifier' && left.type !== 'MemberExpression') return;
        const cache = declaration(sourceCode, left);
        if (isNullish(right) && runsAfterFailure(node)) resets.add(cache);
        if (operator === '??=' && isLongLived(cache)) caches.push({ node, cache });
      },
      'Program:exit'() {
        for (const { node, cache } of caches) {
          const value = unwrap(node.right);
          if (!isPromise(sourceCode, cache, value) || resets.has(cache)) continue;
          if (!isSafe(value) && !isOneShot(node)) context.report({ node, messageId: 'sticky' });
        }
      },
    };
  },
};
