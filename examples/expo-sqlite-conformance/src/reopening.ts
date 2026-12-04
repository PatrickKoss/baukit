import { ignoreFailure } from "@baukit/async";
import { ExpoSqliteStore } from "@baukit/data-contracts-expo-sqlite";
import * as SQLite from "expo-sqlite";

import { assertDeep, RECORDS, type ContractRecord } from "./harness";

export async function checkReopening(): Promise<void> {
  const reopenName = "baukit-reopen.db";
  await ignoreFailure(SQLite.deleteDatabaseAsync(reopenName), "the database may not exist");
  const firstConnection = await SQLite.openDatabaseAsync(reopenName);
  const firstStore = new ExpoSqliteStore<ContractRecord>(
    firstConnection,
    "upgrade",
  );
  await firstStore.initialize();
  await firstStore.records.put(RECORDS.first);
  await firstStore.schemaMetadata.setSchemaMeta({
    name: "contract",
    version: 1,
  });
  await firstConnection.closeAsync();
  const reopenedConnection = await SQLite.openDatabaseAsync(reopenName);
  const reopenedStore = new ExpoSqliteStore<ContractRecord>(
    reopenedConnection,
    "upgrade",
  );
  await reopenedStore.initialize();
  assertDeep(
    await reopenedStore.records.get("b"),
    RECORDS.first,
    "reopened database lost its record",
  );
  assertDeep(
    await reopenedStore.schemaMetadata.getSchemaMeta(),
    { name: "contract", version: 1 },
    "reopened database lost schema metadata",
  );
  await reopenedStore.schemaMetadata.setSchemaMeta({
    name: "contract",
    version: 2,
  });
  await reopenedConnection.closeAsync();
  await SQLite.deleteDatabaseAsync(reopenName);
}
