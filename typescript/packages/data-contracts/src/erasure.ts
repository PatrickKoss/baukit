import type { ProfileErasureMarkerStore, ProfileErasureStage } from './erasure-marker.js';
import { limited } from './storage-limit.js';

/** Server receipt or local fence confirmation. Rust wire receipts always have an operation ID. */
export type ErasureReceipt =
  | { readonly operationId: string | null; readonly status: 'completed' }
  | { readonly operationId: string | null; readonly status: 'pending' };

/** Dependencies for the product-profile erasure sequence. */
export interface ProductProfileErasureDependencies {
  /** A failing hook, such as stopping sync or flushing the outbox, aborts the erase. */
  readonly beforeServerErase?: readonly (() => Promise<void>)[];
  /**
   * `asked` before the server call and `confirmed` after its receipt. Cleared after the local delete, or
   * when the server refuses the first request. Without a receipt it stays `asked`.
   */
  readonly erasureMarker?: { readonly subject: string; readonly store: ProfileErasureMarkerStore };
  readonly eraseServerProfile: () => Promise<ErasureReceipt>;
  readonly eraseLocalPartition: () => Promise<void>;
  readonly signOut: () => Promise<void>;
}

export type ProductProfileErasureStage = 'before-server' | 'server' | 'local' | 'sign-out';

/** Error detail safe to show in diagnostics without user or request content. */
export interface ProductProfileErasureIssue {
  readonly stage: ProductProfileErasureStage;
  readonly cause: string;
}

export type ProductProfileErasureResult =
  | {
      readonly status: 'erased' | 'pending';
      readonly receipt: ErasureReceipt;
      readonly warnings: readonly ProductProfileErasureIssue[];
    }
  | {
      readonly status: 'server-failure' | 'ambiguous';
      readonly error: ProductProfileErasureIssue;
      readonly warnings: readonly ProductProfileErasureIssue[];
    }
  | {
      readonly status: 'local-failure';
      readonly receipt: ErasureReceipt;
      readonly error: ProductProfileErasureIssue;
      readonly signOutError: ProductProfileErasureIssue | null;
      readonly warnings: readonly ProductProfileErasureIssue[];
    }
  | {
      readonly status: 'signout-failure';
      readonly receipt: ErasureReceipt;
      readonly error: ProductProfileErasureIssue;
      readonly warnings: readonly ProductProfileErasureIssue[];
    };

/** Marks a server error whose commit status cannot be determined safely. */
export class AmbiguousProductProfileErasureError extends Error {
  public override readonly name = 'AmbiguousProductProfileErasureError';
  public readonly code = 'product_profile_erasure_ambiguous' as const;

  public constructor(cause?: unknown) {
    super('The server erasure outcome is unknown.', cause === undefined ? undefined : { cause });
  }
}

const SAFE_CAUSE_NAMES = new Set([
  'AbortError',
  'AggregateError',
  'Error',
  'EvalError',
  'NetworkError',
  'RangeError',
  'ReferenceError',
  'SyntaxError',
  'TimeoutError',
  'TypeError',
  'URIError',
]);

function causeName(cause: unknown): string {
  if (!(cause instanceof Error)) return 'UnknownError';
  return SAFE_CAUSE_NAMES.has(cause.name) ? cause.name : 'Error';
}

function issue(stage: ProductProfileErasureStage, cause: unknown): ProductProfileErasureIssue {
  return { stage, cause: causeName(cause) };
}

function isAmbiguous(cause: unknown): boolean {
  return (
    cause instanceof AmbiguousProductProfileErasureError ||
    (typeof cause === 'object' &&
      cause !== null &&
      Reflect.get(cause, 'code') === 'product_profile_erasure_ambiguous')
  );
}

/** The product rows are gone, only the deletion of the identity failed. */
function isErasedWithoutIdentity(cause: unknown): boolean {
  return (
    typeof cause === 'object' &&
    cause !== null &&
    Reflect.get(cause, 'code') === 'erasure_operation_failed'
  );
}

function ambiguousCause(cause: unknown): unknown {
  if (cause instanceof Error && cause.cause !== undefined) return cause.cause;
  return cause;
}

function validateErasureReceipt(receipt: unknown): asserts receipt is ErasureReceipt {
  if (typeof receipt !== 'object' || receipt === null) {
    throw new AmbiguousProductProfileErasureError(new TypeError('Invalid erasure receipt.'));
  }
  const operationId: unknown = Reflect.get(receipt, 'operationId');
  const status: unknown = Reflect.get(receipt, 'status');
  const hasOperationId = typeof operationId === 'string' && operationId.trim().length > 0;
  if (
    (status === 'completed' || status === 'pending') &&
    (operationId === null || hasOperationId)
  ) {
    return;
  }
  throw new AmbiguousProductProfileErasureError(new TypeError('Invalid erasure receipt.'));
}

/** Erases a product profile while preserving retryability at the server boundary. */
export async function eraseProductProfile(
  dependencies: ProductProfileErasureDependencies,
): Promise<ProductProfileErasureResult> {
  const warnings: ProductProfileErasureIssue[] = [];
  const marker = dependencies.erasureMarker;
  let earlierStage: ProfileErasureStage | undefined;
  try {
    for (const hook of dependencies.beforeServerErase ?? []) await hook();
    earlierStage = await marker?.store.stageOf(marker.subject);
    await marker?.store.mark(marker.subject, 'asked');
  } catch (cause) {
    return { status: 'server-failure', error: issue('before-server', cause), warnings };
  }

  let receipt: ErasureReceipt;
  try {
    const candidate: unknown = await dependencies.eraseServerProfile();
    validateErasureReceipt(candidate);
    receipt = candidate;
  } catch (cause) {
    if (isAmbiguous(cause)) {
      return { status: 'ambiguous', error: issue('server', ambiguousCause(cause)), warnings };
    }
    if (!isErasedWithoutIdentity(cause)) await withdrawMarker(marker, earlierStage, warnings);
    return { status: 'server-failure', error: issue('server', cause), warnings };
  }

  await confirmMarker(marker, warnings);
  let localError: ProductProfileErasureIssue | undefined;
  let signOutError: ProductProfileErasureIssue | undefined;
  try {
    await dependencies.eraseLocalPartition();
    await clearMarker(marker, warnings);
  } catch (cause) {
    localError = issue('local', cause);
  } finally {
    try {
      await dependencies.signOut();
    } catch (cause) {
      signOutError = issue('sign-out', cause);
    }
  }

  if (localError !== undefined) {
    return {
      status: 'local-failure',
      receipt,
      error: localError,
      signOutError: signOutError ?? null,
      warnings,
    };
  }
  if (signOutError !== undefined) {
    return { status: 'signout-failure', receipt, error: signOutError, warnings };
  }
  return { status: receipt.status === 'pending' ? 'pending' : 'erased', receipt, warnings };
}

type ErasureMarker = ProductProfileErasureDependencies['erasureMarker'];

async function clearMarker(
  marker: ErasureMarker,
  warnings: ProductProfileErasureIssue[],
): Promise<void> {
  try {
    if (marker !== undefined) await limited(marker.store.clear(marker.subject));
  } catch (cause) {
    warnings.push(issue('local', cause));
  }
}

/** The mark of an earlier request that got no answer stays, and so does the receipt of another tab. */
async function withdrawMarker(
  marker: ErasureMarker,
  earlierStage: ProfileErasureStage | undefined,
  warnings: ProductProfileErasureIssue[],
): Promise<void> {
  try {
    if (marker === undefined || earlierStage !== undefined) return;
    if ((await limited(marker.store.stageOf(marker.subject))) === 'confirmed') return;
  } catch (cause) {
    warnings.push(issue('local', cause));
    return;
  }
  await clearMarker(marker, warnings);
}

/** The local deletion runs anyway. It only cannot be finished by a later start when this fails. */
async function confirmMarker(
  marker: ErasureMarker,
  warnings: ProductProfileErasureIssue[],
): Promise<void> {
  try {
    if (marker !== undefined) await limited(marker.store.mark(marker.subject, 'confirmed'));
  } catch (cause) {
    warnings.push(issue('local', cause));
  }
}
