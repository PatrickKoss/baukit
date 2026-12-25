const MAX_CODE_UNIT = 0xffff;

/** The smallest string above every string that starts with `prefix`, by UTF-16 code units. */
export function prefixUpperBound(prefix: string): string | undefined {
  for (let index = prefix.length - 1; index >= 0; index -= 1) {
    const unit = prefix.charCodeAt(index);
    if (unit < MAX_CODE_UNIT) {
      return prefix.slice(0, index) + String.fromCharCode(unit + 1);
    }
  }
  return undefined;
}
