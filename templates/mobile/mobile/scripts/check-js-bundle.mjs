import { readFileSync } from 'node:fs';
import { Script } from 'node:vm';

import ts from 'typescript';

const HERMES_BYTECODE_MAGIC = 'c61fbc03c103191f';
const MAGIC_BYTES = HERMES_BYTECODE_MAGIC.length / 2;
const SNIPPET_LENGTH = 120;

const isSimple = ({ dotDotDotToken, initializer, name }) =>
  dotDotDotToken === undefined && initializer === undefined && ts.isIdentifier(name);

const isAsync = ({ modifiers }) =>
  modifiers?.some(({ kind }) => kind === ts.SyntaxKind.AsyncKeyword) ?? false;

/**
 * Lists the async arrow functions with a default, destructured or rest parameter in `code`.
 * Hermes compiles them wrongly: the first `await` gives `undefined` without waiting, and a function
 * without an `await` returns `undefined`. See https://github.com/facebook/hermes/issues/1761.
 */
export function brokenAsyncArrows(code, file = 'bundle.js') {
  new Script(code, { filename: file });
  const source = ts.createSourceFile(file, code, {
    languageVersion: ts.ScriptTarget.Latest,
    jsDocParsingMode: ts.JSDocParsingMode.ParseNone,
  });
  const found = [];
  const visit = (node) => {
    if (ts.isArrowFunction(node) && isAsync(node) && !node.parameters.every(isSimple)) {
      const start = node.getStart(source);
      const { line, character } = source.getLineAndCharacterOfPosition(start);
      const snippet = code.slice(start, start + SNIPPET_LENGTH).replaceAll(/\s+/g, ' ');
      found.push({ line: line + 1, column: character + 1, snippet });
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
  return found;
}

function readBundle(file) {
  const bytes = readFileSync(file);
  if (bytes.subarray(0, MAGIC_BYTES).toString('hex') === HERMES_BYTECODE_MAGIC) {
    throw new Error(`${file} is Hermes bytecode; check the JavaScript it was compiled from`);
  }
  return bytes.toString('utf8');
}

if (import.meta.main) {
  const [file] = process.argv.slice(2);
  if (file === undefined) {
    console.error('usage: node scripts/check-js-bundle.mjs BUNDLE');
    process.exit(2);
  }
  const found = brokenAsyncArrows(readBundle(file), file);
  for (const { line, column, snippet } of found) {
    console.error(`js bundle: ${file}:${line}:${column}: ${snippet}`);
  }
  if (found.length > 0) {
    console.error(
      `js bundle: Hermes breaks ${found.length} async arrow function(s) with a default, destructured or rest parameter. ` +
        'Terser makes them, so build the bundle with `--minify false`.',
    );
    process.exitCode = 1;
  }
}
