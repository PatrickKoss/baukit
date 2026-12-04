import { ExpoSqliteStore } from "@baukit/data-contracts-expo-sqlite";

import {
  assert,
  assertDeep,
  expectReject,
  type ContractRecord,
  type Case,
  type CaseContext,
} from "./harness";

export const storageCases: readonly Case[] = [
  {
    name: "real SQLite namespace isolation",
    run: async ({ database }: CaseContext): Promise<void> => {
      const first = new ExpoSqliteStore<ContractRecord>(
        database,
        "native-first",
      );
      const second = new ExpoSqliteStore<ContractRecord>(
        database,
        "native-second",
      );
      await first.initialize();
      await second.initialize();
      await first.records.put({ id: "same", label: "first", payload: 1 });
      await second.records.put({ id: "same", label: "second", payload: 2 });
      assertDeep(
        await first.records.get("same"),
        { id: "same", label: "first", payload: 1 },
        "first namespace collided",
      );
      assertDeep(
        await second.records.get("same"),
        { id: "same", label: "second", payload: 2 },
        "second namespace collided",
      );
    },
  },
  {
    name: "malformed persisted record is redacted",
    run: async ({ database }: CaseContext): Promise<void> => {
      const store = new ExpoSqliteStore<ContractRecord>(
        database,
        "native-private",
      );
      await store.initialize();
      await database.runAsync(
        "INSERT INTO baukit_records (namespace, id, payload) VALUES (?, ?, ?)",
        "native-private",
        "record",
        "private journal content {",
      );
      const cause = await expectReject(
        store.records.get("record"),
        "malformed payload",
      );
      const message = cause instanceof Error ? cause.message : String(cause);
      assert(
        message === "The local database contains an invalid record.",
        "malformed error was unstable",
      );
      assert(!message.includes("journal"), "malformed error leaked payload");
    },
  },
];
