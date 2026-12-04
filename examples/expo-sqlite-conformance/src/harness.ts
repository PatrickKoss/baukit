import type { JsonValue, StoredRecord } from "@baukit/data-contracts";
import type { ExpoSqliteStore } from "@baukit/data-contracts-expo-sqlite";
import type * as SQLite from "expo-sqlite";

export interface ContractRecord extends StoredRecord {
  readonly label: string;
  readonly payload: JsonValue;
}

export interface CaseContext {
  readonly database: SQLite.SQLiteDatabase;
  readonly makeStore: () => Promise<ExpoSqliteStore<ContractRecord>>;
}

export interface Case {
  readonly name: string;
  readonly run: (context: CaseContext) => Promise<void>;
}

export const RECORDS = {
  first: { id: "b", label: "second", payload: { position: 2 } },
  before: { id: "a", label: "inserted before cursor", payload: null },
  second: { id: "c", label: "third", payload: [3] },
  third: { id: "d", label: "fourth", payload: true },
} as const satisfies Record<string, ContractRecord>;

export function assert(condition: boolean, message: string): asserts condition {
  if (!condition) throw new Error(message);
}

export function assertDeep(
  actual: unknown,
  expected: unknown,
  message: string,
): void {
  const actualJson = JSON.stringify(actual);
  const expectedJson = JSON.stringify(expected);
  assert(
    actualJson === expectedJson,
    `${message}: expected ${expectedJson}, received ${actualJson}`,
  );
}

export async function expectReject(
  operation: Promise<unknown>,
  message: string,
): Promise<unknown> {
  try {
    await operation;
  } catch (cause) {
    return cause;
  }
  throw new Error(`${message}: promise resolved`);
}

export function errorCode(cause: unknown): unknown {
  return typeof cause === "object" && cause !== null
    ? Reflect.get(cause, "code")
    : undefined;
}

export const TRANSACTION_HOLD_MS = 50;

export function hold(milliseconds: number): Promise<void> {
  return new Promise((resolve) => {
    setTimeout(resolve, milliseconds);
  });
}
