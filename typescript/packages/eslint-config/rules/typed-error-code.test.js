import { testRule } from './rule-tester.js';
import rule from './typed-error-code.js';

testRule('typed-error-code', rule, {
  valid: [
    'throw new Error("The script is missing");',
    'throw new Error("failed");',
    'throw new CodedError("script_not_found");',
    'if (hasErrorCode(error, "script_not_found")) retry();',
    'if (notice.message === "hello") show();',
    'if (error.message === expected) show();',
  ],
  invalid: [
    ['throw new Error("script_not_found");', 'create'],
    ['reject(new Error("script_not_found", { cause }));', 'create'],
    ['if (error.message === "script_not_found") retry();', 'compare'],
    ['if ("Failed to fetch" !== (cause as Error).message) retry();', 'compare'],
  ],
});
