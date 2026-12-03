/**
 * Subresource Integrity for first-party scripts (PCI DSS 4.0.1 requirement 6.4.3). Pure, so a
 * build plugin computes the digests and this module places and checks them.
 */

const INTEGRITY = /^sha(?:256|384|512)-[A-Za-z0-9+/]+={0,2}$/u;
const SCRIPT_SRC_TAG = /<script\b[^>]*\bsrc\s*=\s*["']([^"']+)["'][^>]*>/giu;
const PRELOAD_TAG =
  /<link\b(?=[^>]*\brel\s*=\s*["']modulepreload["'])[^>]*\bhref\s*=\s*["']([^"']+)["'][^>]*>/giu;
const INTEGRITY_ATTRIBUTE = /\bintegrity\s*=\s*["']([^"']*)["']/iu;
const TAG_END = /\s*\/?>$/u;
const IMPORT_MAP_TYPE = 'importmap';
const FIRST_MODULE_LOAD =
  /<script\b[^>]*\btype\s*=\s*["']module["']|<link\b[^>]*\brel\s*=\s*["']modulepreload["']/iu;

/** A `<script src>` or `<link rel="modulepreload">` in a page. */
export interface ScriptReference {
  readonly tag: string;
  readonly url: string;
  readonly integrity: string | undefined;
}

/** Formats a base64 SHA-384 digest as an `integrity` attribute value. */
export function integrityValue(base64Digest: string): string {
  const value = `sha384-${base64Digest}`;
  if (!INTEGRITY.test(value)) {
    throw new Error(`not a base64 SHA-384 digest: ${base64Digest}`);
  }
  return value;
}

/** Formats an `integrity` value as a CSP hash source, `'sha384-...'`. */
export function integritySource(integrity: string): string {
  if (!INTEGRITY.test(integrity)) {
    throw new Error(`not an integrity value: ${integrity}`);
  }
  return `'${integrity}'`;
}

/** Every external script and module preload in a page, in document order per kind. */
export function scriptReferences(html: string): ScriptReference[] {
  return [...html.matchAll(SCRIPT_SRC_TAG), ...html.matchAll(PRELOAD_TAG)].map((match) => ({
    tag: match[0],
    url: match[1] ?? '',
    integrity: INTEGRITY_ATTRIBUTE.exec(match[0])?.[1],
  }));
}

function withIntegrity(tag: string, integrity: string): string {
  if (INTEGRITY_ATTRIBUTE.test(tag)) {
    return tag.replace(INTEGRITY_ATTRIBUTE, `integrity="${integrity}"`);
  }
  const end = TAG_END.exec(tag)?.[0] ?? '>';
  return `${tag.slice(0, tag.length - end.length)} integrity="${integrity}"${end}`;
}

/**
 * Adds an `integrity` attribute to every script and module preload whose URL `integrityFor`
 * knows. Tags it does not know stay unchanged, so `scriptsWithoutIntegrity` reports them.
 */
export function addScriptIntegrity(
  html: string,
  integrityFor: (url: string) => string | undefined,
): string {
  const rewrite = (tag: string, url: string): string => {
    const integrity = integrityFor(url);
    return integrity === undefined
      ? tag
      : withIntegrity(tag, integritySource(integrity).slice(1, -1));
  };
  return html.replace(SCRIPT_SRC_TAG, rewrite).replace(PRELOAD_TAG, rewrite);
}

/** URLs of scripts and module preloads without an `integrity` attribute. */
export function scriptsWithoutIntegrity(html: string): string[] {
  return scriptReferences(html)
    .filter((reference) => reference.integrity === undefined)
    .map((reference) => reference.url);
}

/**
 * An import map whose `integrity` entries cover modules loaded with `import()`, which a tag
 * attribute cannot reach. Keys are module URLs, values `integrity` attribute values.
 */
export function integrityImportMap(integrity: Readonly<Record<string, string>>): string {
  const entries = Object.entries(integrity).sort(([left], [right]) => left.localeCompare(right));
  for (const [, value] of entries) {
    integritySource(value);
  }
  return `<script type="${IMPORT_MAP_TYPE}">${JSON.stringify({ integrity: Object.fromEntries(entries) })}</script>`;
}

/** Places an import map before the first module script or preload, as browsers require. */
export function insertImportMap(html: string, importMap: string): string {
  const match = FIRST_MODULE_LOAD.exec(html);
  if (match === null) {
    throw new Error('the page has no module script to place the import map before');
  }
  return `${html.slice(0, match.index)}${importMap}\n${html.slice(match.index)}`;
}
