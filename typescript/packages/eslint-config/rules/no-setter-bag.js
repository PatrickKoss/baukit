const MAX_SETTERS = 2;

/** `Dispatch<SetStateAction<T>>`, the type of what `useState` returns. */
function isSetter({ typeAnnotation }) {
  const name = typeAnnotation?.typeAnnotation.typeName;
  return (name?.name ?? name?.right?.name) === 'Dispatch';
}

export default {
  meta: {
    type: 'suggestion',
    docs: { description: 'Disallow types that hand out many state setters' },
    messages: {
      bag: 'Whoever gets these {{count}} setters can put the state into any combination. Use `useReducer`, or pass functions named after what the user does.',
    },
    schema: [],
  },
  create(context) {
    const check = (members) => (node) => {
      const count = node[members].filter(isSetter).length;
      if (count > MAX_SETTERS) context.report({ node, messageId: 'bag', data: { count } });
    };
    return { TSInterfaceBody: check('body'), TSTypeLiteral: check('members') };
  },
};
