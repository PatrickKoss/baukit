import { mkdtemp, mkdir, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import { afterEach, describe, expect, it } from 'vitest';

import { checkBuild, findEmbeddedFonts, findUnhashedInlineScripts } from './check-build.ts';
import { contentSecurityPolicyTemplate, policySlot } from '@baukit/csp';
import { POLICY_TEMPLATE_FILE, scriptHashSources } from './vite-plugin.ts';

const directories: string[] = [];

async function builtApp(pages: Record<string, string>, policy: string): Promise<string> {
  const outDir = await mkdtemp(join(tmpdir(), 'csp-build-'));
  directories.push(outDir);
  await writeFile(join(outDir, POLICY_TEMPLATE_FILE), `${policy}\n`);
  for (const [name, html] of Object.entries(pages)) {
    await mkdir(join(outDir, name, '..'), { recursive: true });
    await writeFile(join(outDir, name), html);
  }
  return outDir;
}

afterEach(async () => {
  await Promise.all(directories.splice(0).map((directory) => rm(directory, { recursive: true })));
});

describe('build check', () => {
  const inline = '<script>window.boot = true;</script>';

  it('fails on an inline script without a matching hash', async () => {
    const policy = contentSecurityPolicyTemplate({
      styles: 'files',
      origins: { api: policySlot('API_URL') },
      scriptHashes: [],
    });
    const outDir = await builtApp({ 'index.html': inline, 'nested/page.html': inline }, policy);

    const findings = await findUnhashedInlineScripts(outDir);

    expect(findings).toHaveLength(2);
    expect(findings[0]).toMatch(/^(index|nested\/page)\.html: 'sha256-/u);
  });

  it('passes when the policy hashes every inline script', async () => {
    const policy = contentSecurityPolicyTemplate({
      styles: 'files',
      origins: { api: policySlot('API_URL') },
      scriptHashes: scriptHashSources(inline),
    });
    const outDir = await builtApp({ 'index.html': inline }, policy);

    await expect(findUnhashedInlineScripts(outDir)).resolves.toEqual([]);
  });

  it('fails and names the stylesheet when a font is in a data: URL', async () => {
    const font = '@font-face{font-family:App;src:url(data:font/woff2;base64,d09GMg==)}';
    const outDir = await builtApp({ 'assets/index.css': font }, "default-src 'self'");

    const { findings } = await checkBuild(outDir, '{"scripts":{}}');

    expect(findings).toEqual(['font in a data: URL, which the policy blocks: assets/index.css']);
  });

  it('accepts a font file next to an image in a data: URL', async () => {
    const css =
      '@font-face{font-family:App;src:url(/assets/app.woff2)}.icon{background:url(data:image/png;base64,iVBO)}';
    const outDir = await builtApp({ 'assets/index.css': css }, "default-src 'self'");

    await expect(findEmbeddedFonts(outDir)).resolves.toEqual([]);
  });
});
