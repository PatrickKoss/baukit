/** Stable blocking failure for conflicting ownership metadata or a subject mismatch. */
export class PersistenceIdentityMismatchError extends Error {
  public override readonly name = 'PersistenceIdentityMismatchError';
  public readonly code = 'persistence_identity_mismatch' as const;

  public constructor(
    message = 'Local data belongs to a different authenticated identity.',
    options?: ErrorOptions,
  ) {
    super(message, options);
  }
}

export function isPersistenceIdentityMismatchError(
  cause: unknown,
): cause is PersistenceIdentityMismatchError {
  return (
    cause instanceof PersistenceIdentityMismatchError ||
    (typeof cause === 'object' &&
      cause !== null &&
      Reflect.get(cause, 'code') === 'persistence_identity_mismatch')
  );
}

/**
 * The stored list of accounts cannot be parsed. A read that failed is not damage. The text of the error names
 * no account.
 */
export class PersistenceRegistryDamagedError extends Error {
  public override readonly name = 'PersistenceRegistryDamagedError';
  public readonly code = 'persistence_registry_damaged' as const;

  public constructor(
    message = 'The list of accounts on this device is damaged; local data was not opened.',
    options?: ErrorOptions,
  ) {
    super(message, options);
  }
}

export function isPersistenceRegistryDamagedError(
  cause: unknown,
): cause is PersistenceRegistryDamagedError {
  return (
    cause instanceof PersistenceRegistryDamagedError ||
    (typeof cause === 'object' &&
      cause !== null &&
      Reflect.get(cause, 'code') === 'persistence_registry_damaged')
  );
}

export function requiredIdentityPart(value: string, label: string): string {
  if (value.trim().length === 0) {
    throw new PersistenceIdentityMismatchError(`${label} must not be empty.`);
  }
  return value;
}
