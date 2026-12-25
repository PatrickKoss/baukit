const LANGUAGE_TAG = /^[A-Za-z]{2,8}(?:-[A-Za-z\d]{1,8})*$/u;
const MAX_LENGTH = 128;

/**
 * The value of `ui_locales` for a sign-in: what `locale` returns, or `undefined` when it throws or
 * returns anything but language tags separated by single spaces. A sign-in never fails because of it.
 */
export function uiLocales(locale: (() => string | undefined) | undefined): string | undefined {
  try {
    const value = locale?.()?.trim();
    if (value === undefined || value.length > MAX_LENGTH) return undefined;
    return value.split(' ').every((tag) => LANGUAGE_TAG.test(tag)) ? value : undefined;
  } catch {
    return undefined;
  }
}
