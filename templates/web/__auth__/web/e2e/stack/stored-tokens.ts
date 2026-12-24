const JWT = /eyJ[\w-]+\.[\w-]+\.[\w-]+/u;

/** One name the browser stores, such as a key, and the text stored under it. */
export interface StoredEntry {
  /** The kind of storage, then the names that lead to the entry. The last one is its own. */
  readonly place: readonly [kind: string, ...names: string[]];
  readonly text: string;
}

/**
 * The places whose own name or text holds a JWT or one of `tokens`. The result
 * is safe to print: it has no stored text, and a name with a token is replaced.
 */
export function tokenPlaces(entries: readonly StoredEntry[], tokens: readonly string[]): string[] {
  const holdsToken = (text: string) =>
    JWT.test(text) || tokens.some((token) => text.includes(token));
  return entries
    .filter(({ place, text }) => holdsToken(place.at(-1) ?? '') || holdsToken(text))
    .map(({ place }) =>
      place.map((name) => (holdsToken(name) ? '(name holds a token)' : name)).join(' > '),
    );
}
