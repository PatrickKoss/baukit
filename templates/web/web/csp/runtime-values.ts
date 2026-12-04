import { readdir, readFile } from 'node:fs/promises';
import { join } from 'node:path';

import { clerkFrontendApiOrigin, originOf, type SlotValues } from '@baukit/csp';

/** Environment variables by name, as Vite's `loadEnv` returns them. */
export type RuntimeEnv = Readonly<Record<string, string | undefined>>;

export type RuntimeValueKind = 'url' | 'bool' | 'scopes' | 'clerk-key' | `pattern:${string}`;

/** One line of `nginx/runtime-values.conf`: the image reads it from `BAUKIT_WEB_<name>`. */
export interface RuntimeValueSpec {
  readonly name: string;
  readonly kind: RuntimeValueKind;
  readonly required: boolean;
  /** The value may stay unset when this other one is set. */
  readonly requiredUnless?: string;
  readonly key: string;
}

export const RUNTIME_VALUES_FILE = 'nginx/runtime-values.conf';
export const PRODUCT_VALUES_DIRECTORY = 'nginx/product.d';
const PRODUCT_VALUES_SUFFIX = '.values';
const NAME = /^[A-Z][A-Z0-9_]*$/u;
const REQUIRED_UNLESS = 'required-unless:';
const KEY = /^[A-Za-z][A-Za-z0-9]*$/u;

function parseKind(name: string, kind: string): RuntimeValueKind {
  if (kind === 'url' || kind === 'bool' || kind === 'scopes' || kind === 'clerk-key') {
    return kind;
  }
  if (kind.startsWith('pattern:') && kind.length > 'pattern:'.length) {
    return `pattern:${kind.slice('pattern:'.length)}`;
  }
  throw new Error(`runtime value ${name} has unknown kind ${kind}`);
}

function parseRequirement(
  name: string,
  text: string,
): Pick<RuntimeValueSpec, 'required' | 'requiredUnless'> {
  if (text.startsWith(REQUIRED_UNLESS) && text.length > REQUIRED_UNLESS.length) {
    return { required: false, requiredUnless: text.slice(REQUIRED_UNLESS.length) };
  }
  if (text !== 'required' && text !== 'optional') {
    throw new Error(`runtime value ${name} must be required, optional or required-unless:<NAME>`);
  }
  return { required: text === 'required' };
}

function parseLine(line: string): RuntimeValueSpec {
  const [name = '', kind = '', required = '', key = '', ...rest] = line.split(/\s+/u);
  if (!NAME.test(name)) {
    throw new Error(`runtime value name ${name} is not upper snake case`);
  }
  if (!KEY.test(key)) {
    throw new Error(`runtime value ${name} has an invalid JSON key`);
  }
  if (rest.length > 0) {
    throw new Error(`runtime value ${name} has extra columns`);
  }
  return { name, kind: parseKind(name, kind), ...parseRequirement(name, required), key };
}

/** Parses the runtime value list the way the image entrypoint does. */
export function parseRuntimeValueSpecs(text: string): RuntimeValueSpec[] {
  const specs = text
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => line !== '' && !line.startsWith('#'))
    .map(parseLine);
  const names = new Set<string>();
  for (const { name, requiredUnless } of specs) {
    if (names.has(name)) {
      throw new Error(`runtime value ${name} is listed twice`);
    }
    if (requiredUnless !== undefined && !names.has(requiredUnless)) {
      throw new Error(`runtime value ${name} must list ${requiredUnless} on an earlier line`);
    }
    names.add(name);
  }
  return specs;
}

function isMissing(error: unknown): boolean {
  return error instanceof Error && 'code' in error && error.code === 'ENOENT';
}

async function productValueFiles(directory: string): Promise<string[]> {
  try {
    return (await readdir(directory))
      .filter((file) => file.endsWith(PRODUCT_VALUES_SUFFIX))
      .sort()
      .map((file) => join(directory, file));
  } catch (error) {
    if (isMissing(error)) {
      return [];
    }
    throw error;
  }
}

/** Reads the template's runtime values and every product `product.d/*.values` file. */
export async function readRuntimeValueSpecs(webRoot: string): Promise<RuntimeValueSpec[]> {
  const productFiles = await productValueFiles(join(webRoot, PRODUCT_VALUES_DIRECTORY));
  const texts = await Promise.all(
    [join(webRoot, RUNTIME_VALUES_FILE), ...productFiles].map((file) => readFile(file, 'utf8')),
  );
  return parseRuntimeValueSpecs(texts.join('\n'));
}

function configured(value: string | undefined): string | undefined {
  return value === undefined || value.trim() === '' ? undefined : value;
}

/**
 * The value of each runtime value for `vite dev` and `vite preview`: `BAUKIT_WEB_<NAME>`, then the
 * older `VITE_<NAME>`, then the default.
 */
export function runtimeValues(
  specs: readonly RuntimeValueSpec[],
  env: RuntimeEnv,
  defaults: RuntimeEnv,
): Record<string, string | undefined> {
  return Object.fromEntries(
    specs.map(({ name }) => [
      name,
      configured(env[`BAUKIT_WEB_${name}`]) ??
        configured(env[`VITE_${name}`]) ??
        configured(defaults[name]),
    ]),
  );
}

function jsonValue(spec: RuntimeValueSpec, value: string): string | boolean {
  if (spec.kind !== 'bool') {
    return value;
  }
  if (value !== 'true' && value !== 'false') {
    throw new Error(`BAUKIT_WEB_${spec.name} must be true or false`);
  }
  return value === 'true';
}

/** The `/runtime-config.json` body: set values under their JSON keys, unset ones left out. */
export function runtimeConfigBody(
  specs: readonly RuntimeValueSpec[],
  values: RuntimeEnv,
): Record<string, string | boolean> {
  const body: Record<string, string | boolean> = {};
  for (const spec of specs) {
    const value = values[spec.name];
    if (value !== undefined) {
      body[spec.key] = jsonValue(spec, value);
    }
  }
  return body;
}

function slotValue(spec: RuntimeValueSpec, value: string | undefined): string | undefined {
  if (spec.kind === 'url') {
    return originOf(value);
  }
  return spec.kind === 'clerk-key' ? clerkFrontendApiOrigin(value) : undefined;
}

/** Policy slot values: the origin of a URL, the frontend API origin of a Clerk key. */
export function policySlotValues(
  specs: readonly RuntimeValueSpec[],
  values: RuntimeEnv,
): SlotValues {
  return Object.fromEntries(specs.map((spec) => [spec.name, slotValue(spec, values[spec.name])]));
}
