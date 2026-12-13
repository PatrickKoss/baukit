import ts from 'typescript';
import { constantValue, isCallTo, propertyName, unwrap } from './ast.js';
import { isSecureStoreFunction, SECURE_STORE } from './secure-store.js';
import { typeInformation } from './type-information.js';

const KEYED = new Set(['getItem', 'getItemAsync', 'setItem', 'setItemAsync', 'deleteItemAsync']);
const WRAPPED = new Set([
  ...KEYED,
  'get',
  'set',
  'delete',
  'read',
  'write',
  'remove',
  'deleteItem',
]);
const SECURE_STORAGE_PORT = 'SecureStoragePort';
const REJECTED = /[^\w.-]/;

const importsSecureStore = (file) =>
  file.statements.some(
    (statement) =>
      ts.isImportDeclaration(statement) &&
      ts.isStringLiteral(statement.moduleSpecifier) &&
      statement.moduleSpecifier.text === SECURE_STORE,
  );

const isPortMember = ({ parent }) =>
  ts.isInterfaceDeclaration(parent) && parent.name.text === SECURE_STORAGE_PORT;

/** `encodeURIComponent` writes `%`, which SecureStore rejects. */
const isPercentEncoded = (node) =>
  isCallTo(node, 'encodeURIComponent') || isCallTo(node, 'encodeURI');

export default {
  meta: {
    type: 'problem',
    docs: {
      description: 'Disallow characters that SecureStore rejects in a key',
      requiresTypeChecking: true,
    },
    messages: {
      key: 'SecureStore throws on this key. A key may only hold letters, digits, `.`, `-` and `_`.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;
    const { typeOf, declarationsOf } = typeInformation(context, 'secure-store-key');

    /** A method of `SecureStoragePort`, or of a type from a file that imports SecureStore. */
    const isWrapper = (callee) =>
      callee.type === 'MemberExpression' &&
      WRAPPED.has(propertyName(callee)) &&
      declarationsOf(callee.property).some(
        (declaration) =>
          isPortMember(declaration) || importsSecureStore(declaration.getSourceFile()),
      );

    const isRejected = (node) => {
      const value = unwrap(node);
      if (value.type === 'TemplateLiteral') {
        return (
          value.quasis.some((part) => REJECTED.test(part.value.cooked)) ||
          value.expressions.some((part) => isPercentEncoded(part) || isRejected(part))
        );
      }
      if (value.type === 'Identifier') {
        const constant = constantValue(sourceCode, value);
        if (constant !== undefined) return isRejected(constant);
      }
      const type = typeOf(value);
      return type.isStringLiteral() && REJECTED.test(type.value);
    };

    return {
      CallExpression(node) {
        const [key] = node.arguments;
        if (key === undefined || key.type === 'SpreadElement') return;
        if (!isSecureStoreFunction(sourceCode, node.callee, KEYED) && !isWrapper(node.callee)) {
          return;
        }
        if (isRejected(key)) context.report({ node: key, messageId: 'key' });
      },
    };
  },
};
