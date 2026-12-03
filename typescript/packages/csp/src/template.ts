/**
 * A policy split into a build-time template and runtime values, so one built
 * app can run against different origins. The template holds one directive per
 * line, with `@NAME@` slots where a runtime origin goes.
 */
import {
  assertHashSources,
  assertProductionOrigins,
  originOf,
  policyDirectives,
  type PolicyOptions,
  type PolicyOrigins,
} from './policy.js';

/** Slot name to its configured URL or origin. `undefined` marks a known slot that is unset. */
export type SlotValues = Readonly<Record<string, string | undefined>>;

const SLOT_NAME = /^[A-Z][A-Z0-9_]*$/u;
const SLOT = /^@([A-Z][A-Z0-9_]*)@$/u;
const NONE = "'none'";
const UPGRADE = 'upgrade-insecure-requests';

/** The template source for a runtime value, `@NAME@`. */
export function policySlot(name: string): string {
  if (!SLOT_NAME.test(name)) {
    throw new Error(`not a policy slot name: ${name}`);
  }
  return `@${name}@`;
}

function slotName(source: string): string | undefined {
  return SLOT.exec(source)?.[1];
}

function isDefined(value: string | undefined): value is string {
  return value !== undefined;
}

function literal(source: string | undefined): string | undefined {
  return source === undefined || slotName(source) !== undefined ? undefined : source;
}

/** The sources that are not slots. */
export function literals(list: readonly string[] | undefined): string[] {
  return (list ?? []).map(literal).filter(isDefined);
}

function withoutSlots(origins: PolicyOrigins): PolicyOrigins {
  return {
    api: literal(origins.api),
    issuer: literal(origins.issuer),
    analytics: literal(origins.analytics),
    media: literal(origins.media),
    suiteHub: literal(origins.suiteHub),
    vendorConnect: literals(origins.vendorConnect),
    vendorImages: literals(origins.vendorImages),
    vendorScripts: literals(origins.vendorScripts),
    vendorFrames: literals(origins.vendorFrames),
  };
}

/**
 * The production policy with slots left in, one directive per line, ending
 * with `upgrade-insecure-requests`. Origins that are not slots must be public
 * HTTPS origins, because the template ships unchanged to every environment.
 */
export function contentSecurityPolicyTemplate(options: PolicyOptions): string {
  assertHashSources(options.scriptHashes);
  assertProductionOrigins(withoutSlots(options.origins));
  return templateText(policyDirectives(options));
}

/** One directive per line, ending with `upgrade-insecure-requests`. */
export function templateText(directives: readonly [string, readonly string[]][]): string {
  const lines = directives.map(([name, sources]) => [name, ...sources].join(' '));
  return [...lines, UPGRADE].join('\n');
}

function resolveSource(source: string | undefined, values: SlotValues): string | undefined {
  if (source === undefined) {
    return undefined;
  }
  const name = slotName(source);
  if (name === undefined) {
    return source;
  }
  if (!Object.hasOwn(values, name)) {
    throw new Error(`no value for policy slot ${source}`);
  }
  return originOf(values[name]);
}

function resolveList(list: readonly string[] | undefined, values: SlotValues): string[] {
  return (list ?? []).map((source) => resolveSource(source, values)).filter(isDefined);
}

/** Replaces every slot in `origins` with the origin of its value and drops unset ones. */
export function resolvePolicySlots(origins: PolicyOrigins, values: SlotValues): PolicyOrigins {
  return {
    api: resolveSource(origins.api, values),
    issuer: resolveSource(origins.issuer, values),
    analytics: resolveSource(origins.analytics, values),
    media: resolveSource(origins.media, values),
    suiteHub: resolveSource(origins.suiteHub, values),
    vendorConnect: resolveList(origins.vendorConnect, values),
    vendorImages: resolveList(origins.vendorImages, values),
    vendorScripts: resolveList(origins.vendorScripts, values),
    vendorFrames: resolveList(origins.vendorFrames, values),
  };
}

function renderDirective(line: string, values: SlotValues): [string, string[]] {
  const [name = '', ...sources] = line.split(/\s+/u);
  const resolved = [
    ...new Set(sources.map((source) => resolveSource(source, values)).filter(isDefined)),
  ];
  return [name, sources.length > 0 && resolved.length === 0 ? [NONE] : resolved];
}

/**
 * Fills a policy template. An unset slot drops out of its directive, and a
 * directive left without sources becomes `'none'`. `upgrade-insecure-requests`
 * drops out when a value is plain `http:`. Throws for a slot `values` lacks.
 */
export function renderPolicyTemplate(template: string, values: SlotValues): string {
  const directives = template
    .split('\n')
    .map((line) => line.trim())
    .filter((line) => line !== '')
    .map((line) => renderDirective(line, values));
  const insecure = directives.some(([, sources]) =>
    sources.some((source) => source.startsWith('http:')),
  );
  return directives
    .filter(([name]) => !(insecure && name === UPGRADE))
    .map(([name, sources]) => [name, ...sources].join(' '))
    .join('; ');
}
