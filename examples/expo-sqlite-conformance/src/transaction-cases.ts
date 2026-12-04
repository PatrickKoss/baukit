import {
  assert,
  assertDeep,
  expectReject,
  errorCode,
  RECORDS,
  type Case,
  type CaseContext,
} from "./harness";

function syntheticQuotaError(): Error {
  const error = new Error("simulated adapter quota");
  error.name = "QuotaExceededError";
  return error;
}

export const transactionCases: readonly Case[] = [
  {
    name: "compound transaction result and commit",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      const result = await store.withTransaction(async (transaction) => {
        await transaction.keyValues.set("first", 1);
        await transaction.keyValues.set("second", 2);
        await transaction.records.put(RECORDS.first);
        await transaction.records.put(RECORDS.second);
        await transaction.schemaMetadata.setSchemaMeta({
          name: "contract",
          version: 1,
        });
        return "committed";
      });
      assert(result === "committed", "transaction result was lost");
      assert(
        (await store.keyValues.get("first")) === 1,
        "first transaction write missing",
      );
      assertDeep(
        (await store.records.list()).items,
        [RECORDS.first, RECORDS.second],
        "record writes missing",
      );
    },
  },
  {
    name: "compound transaction rollback",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await store.keyValues.set("preserved", "before");
      await expectReject(
        store.withTransaction(async (transaction) => {
          await transaction.keyValues.set("preserved", "after");
          await transaction.records.put(RECORDS.first);
          await transaction.schemaMetadata.setSchemaMeta({
            name: "contract",
            version: 1,
          });
          throw new Error("deliberate rollback");
        }),
        "rollback transaction",
      );
      assert(
        (await store.keyValues.get("preserved")) === "before",
        "rollback replaced preserved value",
      );
      assert(
        (await store.records.get("b")) === undefined,
        "rollback retained record",
      );
    },
  },
  {
    name: "record and outbox-shaped transaction",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await store.withTransaction(async (transaction) => {
        await transaction.records.put(RECORDS.first);
        await transaction.keyValues.set("outbox:mutation-1", {
          entityId: "b",
          operation: "put",
        });
      });
      assertDeep(
        await store.records.get("b"),
        RECORDS.first,
        "atomic record missing",
      );
      assertDeep(
        await store.keyValues.get("outbox:mutation-1"),
        { entityId: "b", operation: "put" },
        "atomic outbox entry missing",
      );
    },
  },
  {
    name: "nested transaction join",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      const result = await store.withTransaction(async (transaction) => {
        await transaction.records.put(RECORDS.first);
        return transaction.withTransaction(async (nested) => {
          assert(nested === transaction, "nested transaction did not join");
          await nested.keyValues.set("nested", true);
          return "nested-result";
        });
      });
      assert(result === "nested-result", "nested result was lost");
      assert(
        (await store.keyValues.get("nested")) === true,
        "nested write missing",
      );
    },
  },
  {
    name: "outer rollback includes nested writes",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await expectReject(
        store.withTransaction(async (transaction) => {
          await transaction.withTransaction(async (nested) => {
            await nested.records.put(RECORDS.first);
            await nested.keyValues.set("outbox:mutation-1", true);
          });
          throw new Error("outer failure");
        }),
        "outer rollback",
      );
      assert(
        (await store.records.get("b")) === undefined,
        "nested record survived rollback",
      );
      assert(
        (await store.keyValues.get("outbox:mutation-1")) === undefined,
        "nested key survived rollback",
      );
    },
  },
  {
    name: "quota normalization and rollback",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      const cause = await expectReject(
        store.withTransaction(async (transaction) => {
          await transaction.records.put(RECORDS.first);
          throw syntheticQuotaError();
        }),
        "quota failure",
      );
      assert(
        errorCode(cause) === "storage_quota_exceeded",
        "quota error code was not normalized",
      );
      assert(
        (await store.records.get("b")) === undefined,
        "quota failure did not roll back",
      );
    },
  },
  {
    name: "closed adapter errors",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await store.close();
      const operations = [
        store.keyValues.get("closed"),
        store.records.put(RECORDS.first),
        store.schemaMetadata.getSchemaMeta(),
        store.withTransaction(() => undefined),
      ];
      for (const operation of operations) {
        const cause = await expectReject(operation, "operation after close");
        assert(
          errorCode(cause) === "storage_closed",
          "closed error code mismatch",
        );
      }
    },
  },
  {
    name: "concurrent root transaction serialization",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      const events: string[] = [];
      const first = store.withTransaction(async (transaction) => {
        events.push("first:start");
        await transaction.keyValues.set("order", "first");
        events.push("first:end");
      });
      const second = store.withTransaction(async (transaction) => {
        events.push("second:start");
        assert(
          (await transaction.keyValues.get("order")) === "first",
          "second transaction started early",
        );
        await transaction.keyValues.set("order", "second");
        events.push("second:end");
      });
      await Promise.all([first, second]);
      assertDeep(
        events,
        ["first:start", "first:end", "second:start", "second:end"],
        "transaction order mismatch",
      );
    },
  },
];
