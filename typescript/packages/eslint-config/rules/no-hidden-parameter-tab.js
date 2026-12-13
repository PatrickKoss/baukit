import { some } from './ast.js';
import { attributeValue, expoRouterElement } from './expo-router.js';

const hidesTab = (node) =>
  node.type === 'Property' && node.key.name === 'href' && node.value.value === null;

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Disallow a hidden tab for a route with a parameter' },
    messages: {
      hidden:
        '`{{name}}` is one tab for every parameter, so Back does not return to the one before. Put the route into a `Stack` inside its section.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;
    return {
      JSXOpeningElement(node) {
        if (expoRouterElement(sourceCode, node.name) !== 'Tabs.Screen') return;
        const name = attributeValue(node, 'name')?.value;
        const options = attributeValue(node, 'options');
        if (typeof name !== 'string' || !name.includes('[') || options === undefined) return;
        if (some(sourceCode, options, hidesTab)) {
          context.report({ node, messageId: 'hidden', data: { name } });
        }
      },
    };
  },
};
