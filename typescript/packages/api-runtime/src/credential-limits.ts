import { isTime } from './answer.js';
import type { ApiToken, Permission } from './permissions-api.js';

/** The most that the server stores as a daily limit. */
export const MAX_DAILY_LIMIT = 4_294_967_295;

export type LimitField = 'writeLimitPerDay' | 'spendLimitPerDay';

/** The daily limits as a person types them. An empty text is no limit. */
export type LimitTexts = Readonly<Record<LimitField, string>>;

type Limits = Pick<ApiToken, LimitField>;

const LIMIT_FIELDS: readonly LimitField[] = ['writeLimitPerDay', 'spendLimitPerDay'];
const WHOLE_NUMBER = /^\d+$/u;

const isSpending = ({ action }: Permission): boolean => action === 'spend';

/**
 * The limits to show for a form or for one token or grant. The one for spending is left out while
 * the product has no permission with the action `spend` and the credential has no such limit.
 */
export function limitFields(
  known: readonly Permission[],
  credential: Limits = {},
): readonly LimitField[] {
  const spends = known.some(isSpending) || credential.spendLimitPerDay !== undefined;
  return LIMIT_FIELDS.filter((field) => field !== 'spendLimitPerDay' || spends);
}

/** Whether `selected` can be saved only with a daily spending limit. */
export function needsSpendLimit(
  known: readonly Permission[],
  selected: readonly string[],
): boolean {
  return known.some((permission) => isSpending(permission) && selected.includes(permission.scope));
}

/** The limits of a credential as texts of a form. A new credential has none. */
export function limitTexts(credential: Limits = {}): LimitTexts {
  return {
    writeLimitPerDay: credential.writeLimitPerDay?.toString() ?? '',
    spendLimitPerDay: credential.spendLimitPerDay?.toString() ?? '',
  };
}

/** `null` is no limit, and `undefined` is a text that the server would refuse. */
function parsedLimit(text: string): number | null | undefined {
  const digits = text.trim();
  if (digits === '') return null;
  const limit = Number(digits);
  return WHOLE_NUMBER.test(digits) && limit >= 1 && limit <= MAX_DAILY_LIMIT ? limit : undefined;
}

function checkedLimit(text: string): number | null {
  const limit = parsedLimit(text);
  if (limit === undefined) throw new RangeError('A daily limit is invalid. Check the form first.');
  return limit;
}

export function invalidLimitFields(
  known: readonly Permission[],
  form: LimitTexts & { readonly permissions: readonly string[] },
): readonly LimitField[] {
  return LIMIT_FIELDS.filter((field) => {
    const limit = parsedLimit(form[field]);
    const isMissing = field === 'spendLimitPerDay' && needsSpendLimit(known, form.permissions);
    return limit === undefined || (limit === null && isMissing);
  });
}

/** The limits of a new credential, without the ones that are empty. */
export function newLimits(form: LimitTexts): Limits {
  const writes = checkedLimit(form.writeLimitPerDay);
  const spending = checkedLimit(form.spendLimitPerDay);
  return {
    ...(writes === null ? {} : { writeLimitPerDay: writes }),
    ...(spending === null ? {} : { spendLimitPerDay: spending }),
  };
}

export function isLimitChanged(credential: Limits, form: LimitTexts): boolean {
  return LIMIT_FIELDS.some((field) => parsedLimit(form[field]) !== (credential[field] ?? null));
}

/** Only the limits that the person changed. `null` removes one, and the server keeps the others. */
export function changedLimits(
  credential: Limits,
  form: LimitTexts,
): Partial<Record<LimitField, number | null>> {
  return Object.fromEntries(
    LIMIT_FIELDS.map((field) => [field, checkedLimit(form[field])] as const).filter(
      ([field, limit]) => limit !== (credential[field] ?? null),
    ),
  );
}

/** When the limit of a `grant_limit_reached` answer ends, from its details, in epoch milliseconds. */
export function limitResetAt({ resetsAt }: Readonly<Record<string, unknown>>): number {
  return isTime(resetsAt) ? Date.parse(resetsAt) : nextLimitReset();
}

/** When the daily counts start again after `now`: the next midnight in UTC, in epoch milliseconds. */
export function nextLimitReset(now: number = Date.now()): number {
  return new Date(now).setUTCHours(24, 0, 0, 0);
}
