import { OriginCooldown, type CooldownOptions } from './cooldown.js';
import { ApiUnavailableError } from './errors.js';
import { UNAVAILABLE_SCOPE_HEADER } from './headers.js';

const SERVICE_UNAVAILABLE_STATUS = 503;

interface HoldContext {
  readonly cooldown: OriginCooldown | null;
  readonly requestId: string;
}

interface HoldState {
  readonly request: Request;
  readonly passNetworkHold: boolean;
}

export function resolveCooldown(
  cooldown: CooldownOptions | OriginCooldown | false | undefined,
  now: () => number,
): OriginCooldown | null {
  if (cooldown === false) return null;
  if (cooldown instanceof OriginCooldown) return cooldown;
  return new OriginCooldown(cooldown ?? {}, now);
}

/** Reads the option from the init, or from the request `openapi-fetch` copied it onto. */
export function asksToPassNetworkHold(
  input: RequestInfo | URL,
  init: RequestInit | undefined,
): boolean {
  return hasPassOption(init) || (typeof input !== 'string' && hasPassOption(input));
}

function hasPassOption(source: object | undefined): boolean {
  return source !== undefined && 'passNetworkHold' in source && source.passNetworkHold === true;
}

export function originOf(state: HoldState): string {
  return new URL(state.request.url).origin;
}

export function routeOf(state: HoldState): string {
  return `${state.request.method} ${new URL(state.request.url).pathname}`;
}

/** Rejects when the origin or the route is held, or only when the hold lasts past `until`. */
export function throwIfCoolingDown(context: HoldContext, state: HoldState, until = 0): void {
  const origin = originOf(state);
  const retryAt = heldUntil(context, state, origin, routeOf(state));
  if (retryAt === null || retryAt <= until) return;
  const scope = heldUntil(context, state, origin) === retryAt ? 'origin' : 'route';
  const serverWait = context.cooldown?.retryAfterUntil(origin, routeOf(state));
  const reason = serverWait === retryAt ? 'retry-after' : 'network';
  throw new ApiUnavailableError(context.requestId, retryAt, scope, reason);
}

/** True when only the caller's `passNetworkHold` lets the next attempt out. */
export function isPassingNetworkHold(context: HoldContext, state: HoldState): boolean {
  return (
    state.passNetworkHold && (context.cooldown?.blockedUntil(originOf(state)) ?? null) !== null
  );
}

function heldUntil(
  { cooldown }: HoldContext,
  { passNetworkHold }: HoldState,
  origin: string,
  route?: string,
): number | null {
  if (cooldown === null) return null;
  return passNetworkHold
    ? cooldown.retryAfterUntil(origin, route)
    : cooldown.blockedUntil(origin, route);
}

export function holdForRetryAfter(
  { cooldown }: HoldContext,
  state: HoldState,
  response: Response,
  delayMs: number,
): void {
  cooldown?.coolDown(
    originOf(state),
    delayMs,
    isServiceWide(response) ? undefined : routeOf(state),
  );
}

function isServiceWide(response: Response): boolean {
  return (
    response.status === SERVICE_UNAVAILABLE_STATUS && response.headers.has(UNAVAILABLE_SCOPE_HEADER)
  );
}
