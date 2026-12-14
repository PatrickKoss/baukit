// Reads {"twin": NAME, "cases": [...]} on stdin and prints one TypeScript output per case.
// scripts/twin-diff compares them with the Rust outputs. Needs the built packages' dist/.
import { readFileSync } from "node:fs";

const packages = new URL("../../typescript/packages/", import.meta.url);
const syncClient = await import(
  new URL("sync-client/dist/index.js", packages).href
);
const apiRuntime = await import(
  new URL("api-runtime/dist/index.js", packages).href
);
const erasureClient = await import(
  new URL("api-runtime/dist/erasure.js", packages).href
);

function hlc(trace) {
  let state = trace.start;
  return trace.steps.map((step) => {
    try {
      const next =
        step.op === "now"
          ? syncClient.nowStep(state, step.physical)
          : syncClient.observeStep(
              state,
              step.physical,
              step.remote,
              trace.maxDriftMs,
            );
      const timestamp = syncClient.encodeHybridLogicalTimestamp(
        next[0],
        next[1],
      );
      state = next;
      return { state: next, timestamp };
    } catch (error) {
      if (error instanceof syncClient.HybridLogicalClockError)
        return { error: error.code };
      return { thrown: String(error) };
    }
  });
}

function pull(window) {
  if ("nextRevision" in window) {
    return syncClient.pagePassHorizon(
      { revision: window.nextRevision, withinRevision: window.withinRevision },
      window.horizonRevision,
    );
  }
  return syncClient.checkPassCursor(
    { revision: window.cursor, withinRevision: window.withinRevision },
    window.horizonRevision,
    window.passHorizonRevision,
  );
}

const IDEMPOTENCY_KEY = "b7e64cbd-4521-4515-b4c7-3ffb1c7a72b7";

async function erasure(vector) {
  const transport = new apiRuntime.MockFetch();
  const runtime = apiRuntime.createApiRuntime({
    baseUrl: "https://api.example.test",
    environment: "test",
    fetch: transport.fetch,
    retry: false,
  });
  const slots = new Map();
  const client = erasureClient.createProfileErasureClient({
    fetch: runtime.fetch,
    account: "account-1",
    storage: {
      get: (slot) => slots.get(slot) ?? null,
      set: (slot, value) => void slots.set(slot, value),
      delete: (slot) => void slots.delete(slot),
    },
    keyFactory: () => IDEMPOTENCY_KEY,
  });
  transport.enqueueJson(vector.receipt, { status: vector.httpStatus });
  try {
    return { clientOutcome: "receipt", receipt: await client.erase() };
  } catch (error) {
    if (error instanceof erasureClient.ProfileErasureOperationFailedError) {
      return { clientOutcome: "failed" };
    }
    return { clientOutcome: "error", error: String(error) };
  }
}

const twins = { hlc, pull, erasure };
const request = JSON.parse(readFileSync(0, "utf8"));
const replay = twins[request.twin];
if (replay === undefined) throw new Error(`unknown twin ${request.twin}`);
const outputs = [];
for (const input of request.cases) outputs.push(await replay(input));
process.stdout.write(JSON.stringify(outputs));
