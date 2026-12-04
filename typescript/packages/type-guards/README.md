# `@baukit/type-guards`

Runtime type guards for validating `unknown` JSON without double casts. The package has no
dependencies. The Baukit packages that parse tokens, plans and API payloads share it.

## Exports

| Guard                      | Accepts                                           |
| -------------------------- | ------------------------------------------------- |
| `isRecord`                 | any object that is not `null` and not an array    |
| `isString`                 | any string                                        |
| `isNonEmptyString`         | a string with at least one character              |
| `isBoolean`                | `true` or `false`                                 |
| `isSafeInteger`            | a number for which `Number.isSafeInteger` is true |
| `isNonNegativeSafeInteger` | a safe integer of zero or more                    |
| `isStringArray`            | an array whose every item is a string             |
| `nullable(guard)`          | whatever `guard` accepts, and `null`              |
| `isOneOf(values)`          | exactly the listed strings, numbers or booleans   |

Each guard is a TypeScript type predicate, so a passing check narrows the value.

## Example

```ts
import { isNonEmptyString, isRecord, isSafeInteger, nullable } from '@baukit/type-guards';

interface Claims {
  readonly sub: string;
  readonly exp: number | null;
}

const isOptionalInteger = nullable(isSafeInteger);

export function parseClaims(value: unknown): Claims | undefined {
  if (!isRecord(value)) return undefined;
  const { sub, exp } = value;
  if (!isNonEmptyString(sub) || !isOptionalInteger(exp)) return undefined;
  return { sub, exp };
}
```

## JSON, keys and error codes

```ts
import { CodedError, hasErrorCode, isOneOf, keysOf, parseJson } from '@baukit/type-guards';

const labels = { light: 'Light', dark: 'Dark' };
const isTheme = isOneOf(keysOf(labels));
const theme = parseJson(localStorage.getItem('theme'), isTheme) ?? 'light';

try {
  throw new CodedError('draft_not_found');
} catch (error) {
  if (!hasErrorCode(error, 'draft_not_found', 'draft_expired')) throw error;
  showMessage(messages[error.code]);
}
```

- `parseJson` returns `undefined` for malformed JSON, for a value the guard rejects and for the
  `null` that storage returns for a missing key.
- `keysOf` types the keys of a record you declared. Do not use it on parsed data, which can hold
  other keys.
- `hasErrorCode` accepts any error object with a `code` field, so it also matches `OidcError`.

The baukit rules forbid `as unknown as T` on untrusted data. Use these guards instead. See the
[frontend guide](../../../docs/guide/frontend.md).
