import { MAX_PAGE_SIZE } from "@baukit/data-contracts";

import {
  assert,
  assertDeep,
  expectReject,
  RECORDS,
  type Case,
  type CaseContext,
} from "./harness";

export const recordCases: readonly Case[] = [
  {
    name: "record CRUD and replacement",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await store.records.put(RECORDS.first);
      assertDeep(
        await store.records.get("b"),
        RECORDS.first,
        "record put failed",
      );
      const replacement = { ...RECORDS.first, label: "replacement" };
      await store.records.put(replacement);
      assertDeep(
        await store.records.get("b"),
        replacement,
        "record replacement failed",
      );
      await store.records.delete("b");
      assert(
        (await store.records.get("b")) === undefined,
        "record delete failed",
      );
      await store.records.delete("missing");
    },
  },
  {
    name: "empty terminal record page",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      assertDeep(
        await store.records.list({ limit: 2 }),
        { items: [], nextCursor: null },
        "empty page mismatch",
      );
    },
  },
  {
    name: "exact-size terminal record page",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await store.records.put(RECORDS.second);
      await store.records.put(RECORDS.first);
      assertDeep(
        await store.records.list({ limit: 2 }),
        { items: [RECORDS.first, RECORDS.second], nextCursor: null },
        "terminal page mismatch",
      );
    },
  },
  {
    name: "stable keyset record cursor",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await store.records.put(RECORDS.first);
      await store.records.put(RECORDS.second);
      await store.records.put(RECORDS.third);
      const page = await store.records.list({ limit: 1 });
      assertDeep(page.items, [RECORDS.first], "first page mismatch");
      assert(page.nextCursor !== null, "first page did not return a cursor");
      await store.records.put(RECORDS.before);
      assertDeep(
        await store.records.list({ cursor: page.nextCursor, limit: 2 }),
        { items: [RECORDS.second, RECORDS.third], nextCursor: null },
        "keyset cursor was unstable",
      );
    },
  },
  {
    name: "invalid record bounds and cursors",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await expectReject(store.records.list({ limit: 0 }), "zero limit");
      await expectReject(
        store.records.list({ limit: MAX_PAGE_SIZE + 1 }),
        "unbounded limit",
      );
      await expectReject(
        store.records.list({ limit: 1.5 }),
        "fractional limit",
      );
      await expectReject(
        store.records.list({ cursor: "not-an-adapter-cursor" }),
        "invalid cursor",
      );
    },
  },
  {
    name: "schema metadata replacement",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      assert(
        (await store.schemaMetadata.getSchemaMeta()) === undefined,
        "schema metadata existed",
      );
      await store.schemaMetadata.setSchemaMeta({ name: "notes", version: 1 });
      assertDeep(
        await store.schemaMetadata.getSchemaMeta(),
        { name: "notes", version: 1 },
        "schema metadata mismatch",
      );
      await store.schemaMetadata.setSchemaMeta({ name: "notes", version: 2 });
      assertDeep(
        await store.schemaMetadata.getSchemaMeta(),
        { name: "notes", version: 2 },
        "schema upgrade mismatch",
      );
    },
  },
];
