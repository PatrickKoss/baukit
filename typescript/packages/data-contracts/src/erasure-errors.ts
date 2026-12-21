export function missingEraseHook(): Error {
  return new Error('Active partition erasure requires a configured persistence erase hook.');
}

export function profileErasedError(): Error {
  return new Error('The server profile was erased; sign in again to continue.');
}

export function erasureFailure(cause: unknown): Error {
  return cause instanceof Error ? cause : new Error('Local profile erasure failed.');
}
