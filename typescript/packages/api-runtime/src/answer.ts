import { isString, parseJson } from '@baukit/type-guards';

export function isTime(value: unknown): value is string {
  return isString(value) && !Number.isNaN(Date.parse(value));
}

export function isMissingOr(guard: (value: unknown) => boolean, value: unknown): boolean {
  return value === undefined || guard(value);
}

/** The checked JSON body of `answer`. `name` tells in the error which answer was invalid. */
export async function parsedAnswer<T>(
  answer: Promise<Response>,
  guard: (value: unknown) => value is T,
  name: string,
): Promise<T> {
  const value = parseJson(await (await answer).text(), guard);
  if (value === undefined) throw new TypeError(`The API returned an invalid ${name} response.`);
  return value;
}
