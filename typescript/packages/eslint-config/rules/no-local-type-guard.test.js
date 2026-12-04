import rule from './no-local-type-guard.js';
import { testRule } from './rule-tester.js';

const guard = (body) =>
  `function isRecord(value: unknown): value is Record<string, unknown> { return ${body}; }`;

testRule('no-local-type-guard', rule, {
  valid: [
    "import { isRecord } from '@baukit/type-guards';",
    'function isUser(value: unknown): value is User { return typeof value === "object"; }',
    guard('typeof value === "object" && hasOwner(value)'),
  ],
  invalid: [
    [guard('typeof value === "object" && value !== null'), 'copy'],
    [guard('typeof value === "object" && value !== null && !Array.isArray(value)'), 'copy'],
    [
      'const isObject = (value: unknown): value is Record<string, unknown> => typeof value === "object";',
      'copy',
    ],
  ],
});
