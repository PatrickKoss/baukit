/** Runs `captureError` of a client that may throw or reject. */
export async function sendReport(send: () => Promise<void>): Promise<void> {
  try {
    await send();
  } catch {
    // A client that fails must not raise an error that the handlers report again.
  }
}
