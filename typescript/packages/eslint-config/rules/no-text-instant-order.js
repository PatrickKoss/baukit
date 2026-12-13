import ts from 'typescript';
import { constantValue, propertyName, unwrap } from './ast.js';
import { typeInformation } from './type-information.js';

const ORDER = new Set(['<', '<=', '>', '>=']);
const INSTANT = /[a-z](_at|At)$/;

/** Names such as `created_at`. */
const isInstant = (node) => {
  const value = unwrap(node);
  return INSTANT.test(value.type === 'Identifier' ? value.name : propertyName(value));
};

const isIsoText = (node) =>
  ts.isCallExpression(node) &&
  ts.isPropertyAccessExpression(node.expression) &&
  node.expression.name.text === 'toISOString';

/** Whether the code below `node` writes `name: date.toISOString()`. */
const writesIsoText = (node, name) =>
  (ts.isPropertyAssignment(node) && node.name.getText() === name && isIsoText(node.initializer)) ||
  ts.forEachChild(node, (child) => writesIsoText(child, name)) === true;

export default {
  meta: {
    type: 'problem',
    docs: {
      description: 'Disallow ordering timestamps as text',
      requiresTypeChecking: true,
    },
    messages: {
      order:
        'Text order is wrong for timestamps with a different offset or number of digits. Use `compareInstants` from `@baukit/localization-core`.',
    },
    schema: [],
  },
  create(context) {
    const { sourceCode } = context;
    const { checker, typeOf, declarationsOf } = typeInformation(context, 'no-text-instant-order');
    const isText = (node) => {
      const type = checker.getNonNullableType(typeOf(node));
      const parts = type.isUnion() ? type.types : [type];
      return parts.every((part) => (part.flags & ts.TypeFlags.StringLike) !== 0);
    };
    /** `activity.lastFailure` for that text and for a `const` that holds it. */
    const pathOf = (node) => {
      const value = unwrap(node);
      const constant = value.type === 'Identifier' ? constantValue(sourceCode, value) : undefined;
      if (constant?.type === 'MemberExpression') return pathOf(constant);
      return value.type === 'MemberExpression' && propertyName(value) !== undefined
        ? `${pathOf(value.object)}.${propertyName(value)}`
        : sourceCode.getText(value);
    };
    const recordOf = (node) => pathOf(node).replace(/[^.]+$/, '');
    /** Fields of one record, or of a record inside it, come from one writer and share a format. */
    const isSameRecord = (left, right) => {
      const [outer, inner] = [recordOf(left), recordOf(right)].sort((a, b) => a.length - b.length);
      return outer !== '' && inner.startsWith(outer);
    };
    /** The file that declares the field fills it with `toISOString()`, which has one format. */
    const isIsoField = (node) => {
      const value = unwrap(node);
      return (
        value.type === 'MemberExpression' &&
        declarationsOf(value.property).some((declaration) =>
          writesIsoText(declaration.getSourceFile(), propertyName(value)),
        )
      );
    };
    const check = (node, left, right) => {
      if (isSameRecord(left, right) || (isIsoField(left) && isIsoField(right))) return;
      if ((isInstant(left) || isInstant(right)) && isText(left) && isText(right)) {
        context.report({ node, messageId: 'order' });
      }
    };
    return {
      BinaryExpression(node) {
        if (ORDER.has(node.operator)) check(node, node.left, node.right);
      },
      CallExpression(node) {
        const [other] = node.arguments;
        if (other !== undefined && propertyName(node.callee) === 'localeCompare') {
          check(node, node.callee.object, other);
        }
      },
    };
  },
};
