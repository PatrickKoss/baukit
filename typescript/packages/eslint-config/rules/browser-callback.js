import { ancestor, isFunction, propertyName } from './ast.js';

const BROWSER_METHODS = new Set([
  '$$eval',
  '$eval',
  'addInitScript',
  'evaluate',
  'evaluateAll',
  'evaluateHandle',
  'waitForFunction',
]);

/** Whether Playwright runs the code in the page, where it cannot call anything it imports. */
export const runsInBrowser = (node) =>
  ancestor(
    node,
    (parent) =>
      isFunction(parent) &&
      parent.parent.type === 'CallExpression' &&
      parent.parent.arguments.includes(parent) &&
      BROWSER_METHODS.has(propertyName(parent.parent.callee)),
  ) !== undefined;
