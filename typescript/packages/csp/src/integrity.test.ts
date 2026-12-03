import { createHash } from 'node:crypto';

import { describe, expect, it } from 'vitest';

import {
  addScriptIntegrity,
  inlineScripts,
  insertImportMap,
  integrityImportMap,
  integritySource,
  integrityValue,
  scriptReferences,
  scriptsWithoutIntegrity,
} from './index.js';

function sha384(text: string): string {
  return integrityValue(createHash('sha384').update(text, 'utf8').digest('base64'));
}

const ENTRY = '/assets/index-a1b2c3d4.js';
const LAZY = '/assets/bootstrap-e5f6g7h8.js';
const PAGE = `<!doctype html>
<html>
  <head>
    <script type="module" crossorigin src="${ENTRY}"></script>
    <link rel="modulepreload" crossorigin href="${LAZY}">
    <link rel="stylesheet" href="/assets/index.css">
  </head>
  <body><script src="https://cdn.example.test/widget.js"></script></body>
</html>`;

describe('script integrity', () => {
  const known: Record<string, string> = { [ENTRY]: sha384('entry'), [LAZY]: sha384('lazy') };

  it('formats SHA-384 digests and refuses anything else', () => {
    const value = sha384('entry');

    expect(value).toMatch(/^sha384-[A-Za-z0-9+/]{64}$/u);
    expect(integritySource(value)).toBe(`'${value}'`);
    expect(() => integrityValue('not base64!')).toThrow('not a base64 SHA-384 digest');
    expect(() => integritySource('md5-abc')).toThrow('not an integrity value');
  });

  it('adds integrity to known scripts and preloads and leaves the rest for the check', () => {
    const html = addScriptIntegrity(PAGE, (url) => known[url]);

    expect(scriptReferences(html)).toEqual([
      expect.objectContaining({ url: ENTRY, integrity: known[ENTRY] }),
      expect.objectContaining({ url: 'https://cdn.example.test/widget.js', integrity: undefined }),
      expect.objectContaining({ url: LAZY, integrity: known[LAZY] }),
    ]);
    expect(scriptsWithoutIntegrity(html)).toEqual(['https://cdn.example.test/widget.js']);
    expect(html).toContain('<link rel="stylesheet" href="/assets/index.css">');
  });

  it('replaces a stale integrity attribute instead of adding a second one', () => {
    const stale = `<script type="module" src="${ENTRY}" integrity="${sha384('old')}"></script>`;

    const html = addScriptIntegrity(stale, (url) => known[url]);

    expect(html.match(/integrity=/gu)).toHaveLength(1);
    expect(scriptReferences(html)[0]?.integrity).toBe(known[ENTRY]);
  });

  it('reports every script without integrity on an untouched page', () => {
    expect(scriptsWithoutIntegrity(PAGE)).toEqual([
      ENTRY,
      'https://cdn.example.test/widget.js',
      LAZY,
    ]);
  });

  it('places a sorted integrity import map before the first module load', () => {
    const map = integrityImportMap({ [LAZY]: sha384('lazy'), [ENTRY]: sha384('entry') });

    const html = insertImportMap(PAGE, map);

    expect(html.indexOf('type="importmap"')).toBeLessThan(html.indexOf('type="module"'));
    const [body] = inlineScripts(html);
    expect(JSON.parse(body ?? '')).toEqual({
      integrity: { [ENTRY]: sha384('entry'), [LAZY]: sha384('lazy') },
    });
    expect(Object.keys((JSON.parse(body ?? '') as { integrity: object }).integrity)).toEqual([
      LAZY,
      ENTRY,
    ]);
  });

  it('refuses a page without module scripts and a map with a bad value', () => {
    expect(() => insertImportMap('<p>no scripts</p>', integrityImportMap({}))).toThrow(
      'no module script',
    );
    expect(() => integrityImportMap({ [ENTRY]: 'sha1-abc' })).toThrow('not an integrity value');
  });
});
