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
    'if (cause.message !== "Invalid EPUB XML.") throw cause;',
    'if (error.message !== "injected write failure") throw error;',
    'if ("Failed to fetch" !== (cause as Error).message) retry();',
    'throw Object.assign(new Error("resync_required"), { code: "resync_required" });',
    'throw Object.assign(new Error("resync_required"), { code });',
  ],
  invalid: [
    ['throw new Error("script_not_found");', 'create'],
    ['reject(new Error("script_not_found", { cause }));', 'create'],
    ['if (error.message === "script_not_found") retry();', 'compare'],
    ['if ("script_not_found" !== (cause as Error).message) retry();', 'compare'],
    ['if (error.message !== "manual_account.value_limit") throw error;', 'compare'],
    ['throw Object.assign(new Error("resync_required"), { retry: true });', 'create'],
  ],
});
