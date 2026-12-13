import { expoRouterElement } from './expo-router.js';

export default {
  meta: {
    type: 'problem',
    docs: { description: 'Require `Tabs` of Expo Router to say where Back goes' },
    messages: {
      missing:
        'Without `backBehavior`, Back always opens the first tab. Set `backBehavior="fullHistory"`, so it opens the screen the user came from.',
    },
    schema: [],
  },
  create(context) {
    return {
      JSXOpeningElement(node) {
        if (expoRouterElement(context.sourceCode, node.name) !== 'Tabs') return;
        const isSet = node.attributes.some(
          (attribute) =>
            attribute.type === 'JSXSpreadAttribute' || attribute.name.name === 'backBehavior',
        );
        if (!isSet) context.report({ node: node.name, messageId: 'missing' });
      },
    };
  },
};
