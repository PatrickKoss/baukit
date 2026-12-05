import { propertyName, unwrap } from './ast.js';

const isAssertion = (node) => node.type.startsWith('TS');

/** Whether `node` is `process.env` with a type assertion around `process` or `process.env`. */
function isCastEnv(node) {
  const env = unwrap(node);
  if (propertyName(env) !== 'env' || unwrap(env.object).name !== 'process') return false;
  return isAssertion(node) || isAssertion(env.object);
}

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow type assertions on `process.env` before `EXPO_PUBLIC_*`' },
    messages: {
      cast: 'Expo does not inline a variable behind a type assertion, so the app reads `undefined`. Write `process.env.{{name}}`.',
    },
    schema: [],
  },
  create: (context) => ({
    MemberExpression(node) {
      const name = String(propertyName(node));
      if (name.startsWith('EXPO_PUBLIC_') && isCastEnv(node.object)) {
        context.report({ node, messageId: 'cast', data: { name } });
      }
    },
  }),
};
