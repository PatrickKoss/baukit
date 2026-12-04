import { type JsonValue } from "@baukit/data-contracts";

import { assert, assertDeep, type Case, type CaseContext } from "./harness";

export const keyValueCases: readonly Case[] = [
  {
    name: "key/value JSON round-trip and reference isolation",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      const value: JsonValue = {
        array: [null, true, 42, "text"],
        nested: { ready: false },
      };
      await store.keyValues.set("value", value);
      assertDeep(
        await store.keyValues.get("value"),
        value,
        "JSON value did not round-trip",
      );
      const loaded = (await store.keyValues.get("value")) as {
        nested: { ready: boolean };
      };
      loaded.nested.ready = true;
      assertDeep(
        await store.keyValues.get("value"),
        value,
        "loaded value leaked a mutable reference",
      );
    },
  },
  {
    name: "missing key/value operations",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      assert(
        (await store.keyValues.get("missing")) === undefined,
        "missing key was present",
      );
      await store.keyValues.delete("missing");
    },
  },
  {
    name: "key/value replacement, delete, and clear",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await store.keyValues.set("first", 1);
      await store.keyValues.set("first", 2);
      await store.keyValues.set("second", 3);
      assert((await store.keyValues.get("first")) === 2, "replacement failed");
      await store.keyValues.delete("first");
      assert(
        (await store.keyValues.get("first")) === undefined,
        "delete failed",
      );
      await store.keyValues.clear();
      assert(
        (await store.keyValues.get("second")) === undefined,
        "clear failed",
      );
    },
  },
  {
    name: "key/value prefix clear matches the exact prefix",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      const cleared = [
        "draft:a:",
        "draft:a:1",
        "draft:a:2",
        "draft:a:😀",
        "draft:a:\uffffz",
      ];
      const kept = [
        "draft:ab",
        "draft:b:1",
        "Draft:a:3",
        "draft:",
        "other",
        "draftXa:1",
      ];
      for (const key of [...cleared, ...kept]) {
        await store.keyValues.set(key, key);
      }
      await store.keyValues.clearPrefix("draft:a:");
      await store.keyValues.clearPrefix("d%");
      await store.keyValues.clearPrefix("draft_");
      await store.keyValues.clearPrefix("draft*");
      for (const key of cleared) {
        assert(
          (await store.keyValues.get(key)) === undefined,
          `prefix clear kept ${key}`,
        );
      }
      for (const key of kept) {
        assert(
          (await store.keyValues.get(key)) === key,
          `prefix clear removed ${key}`,
        );
      }
    },
  },
  {
    name: "key/value prefix clear without a match and with an empty prefix",
    run: async ({ makeStore }: CaseContext): Promise<void> => {
      const store = await makeStore();
      await store.keyValues.set("kept", 1);
      await store.keyValues.clearPrefix("missing:");
      assert(
        (await store.keyValues.get("kept")) === 1,
        "unmatched prefix clear removed a key",
      );
      await store.keyValues.clearPrefix("");
      assert(
        (await store.keyValues.get("kept")) === undefined,
        "empty prefix clear kept a key",
      );
    },
  },
];
