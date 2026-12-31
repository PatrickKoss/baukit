export type PlanMode = 'hub' | 'standalone';

export type BillingChannel =
  'web' | 'app_store' | 'play_store' | 'family' | 'organization' | 'promo';

/** The hub ticket's optional `billing` claim, passed through by the product backend. */
export interface BillingClaim {
  readonly channel: BillingChannel;
  readonly soldBy?: string;
  readonly manageUrl?: string;
}

/** The organization a member read the plan for. */
export interface EntitlementOrganization {
  readonly organizationId: string;
  readonly name: string | null;
}

/** The body of the product backend's `GET /me/entitlement`. */
export interface VerifiedEntitlement {
  readonly mode: PlanMode;
  readonly suiteSubject: string;
  readonly tier: string;
  readonly features: readonly string[];
  readonly revision: number;
  /** The hub `/plans` page in hub mode, null in standalone mode. */
  readonly plansUrl: string | null;
  readonly billing: BillingClaim | null;
  /** Set when the backend served an organization's plan to a member. */
  readonly organization?: EntitlementOrganization | null;
}

/** The body of the product backend's `GET /me/credits`. */
export interface CreditBalanceSnapshot {
  readonly suiteSubject: string;
  readonly wallet: string;
  readonly revision: number;
  readonly total: number;
  readonly grant: { readonly available: number; readonly expiresAt: number | null };
  readonly packs: readonly { readonly available: number; readonly expiresAt: number }[];
}

export interface PlanReadOptions {
  /**
   * Sends the request although network failures hold the origin. Set it for a press on "Try again",
   * never for a read that a timer or an app resume starts. It is the option of the same name of the
   * `fetch` of `@baukit/api-runtime`.
   */
  readonly passNetworkHold?: boolean;
}

/**
 * Product backend calls. `null` means the session has no suite identity. Hand the options on to
 * `fetch`.
 */
export interface EntitlementBackend {
  refreshEntitlement(options?: PlanReadOptions): Promise<VerifiedEntitlement | null>;
  creditBalance?(options?: PlanReadOptions): Promise<CreditBalanceSnapshot | null>;
  /** The plan of an organization the account acts for, sent with `X-Organization-Id`. */
  organizationEntitlement?(
    organizationId: string,
    options?: PlanReadOptions,
  ): Promise<VerifiedEntitlement | null>;
}

export interface TicketClaimsLike {
  readonly sub: string;
  readonly tier: string;
  readonly features: readonly string[];
  readonly rev: number;
  readonly billing?: BillingClaim;
}

export function entitlementFromTicket(
  claims: TicketClaimsLike,
  plansUrl: string | null = null,
): VerifiedEntitlement {
  return {
    mode: 'hub',
    suiteSubject: claims.sub,
    tier: claims.tier,
    features: claims.features,
    revision: claims.rev,
    plansUrl,
    billing: claims.billing ?? null,
  };
}

export function hasFeature(entitlement: VerifiedEntitlement | null, key: string): boolean {
  return entitlement?.features.includes(key) ?? false;
}
