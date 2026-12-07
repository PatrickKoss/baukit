import { isStateUpdate, propertyName, unwrap } from './ast.js';

const APP_VALUES = new Set(['ArrowFunctionExpression', 'Property', 'ReturnStatement']);
const ERROR_METHODS = new Set(['onError', 'setError']);

const isMessageOf = (node, name) => {
  const value = unwrap(node);
  return propertyName(value) === 'message' && value.object.name === name;
};

/** `name` in `name instanceof Error`. An error class of the app may hold text for users. */
const checkedError = ({ left, operator, right }) =>
  operator === 'instanceof' && right.name === 'Error' ? left.name : undefined;

/** The call whose argument, or the statement or property whose value, is `node`. */
const consumer = ({ parent }) => (parent.type === 'LogicalExpression' ? consumer(parent) : parent);

/** A variable or an argument can also feed a log, so only values that reach the app count. */
function reachesApp(node) {
  const parent = consumer(node);
  if (parent.type !== 'CallExpression') return APP_VALUES.has(parent.type);
  const { name = propertyName(parent.callee) } = parent.callee;
  return isStateUpdate(parent) || ERROR_METHODS.has(name);
}

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow `error.message` as a value the app uses or shows' },
    messages: {
      text: "Users should not read exception text. Map an error code to a translated text, for example with `hasErrorCode` from `@baukit/type-guards`. A worker or another channel sends the code, such as `{ type: 'failed', code: 'parse' }`, and the page maps it; send the text only to telemetry.",
    },
    schema: [],
  },
  create: (context) => ({
    ConditionalExpression(node) {
      const name = checkedError(node.test);
      if (name === undefined || !isMessageOf(node.consequent, name)) return;
      if (reachesApp(node)) context.report({ node, messageId: 'text' });
    },
  }),
};
