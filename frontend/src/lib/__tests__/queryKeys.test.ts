import { describe, expect, it } from "vitest";
import {
  DELTA_TOPIC_QUERY_KEYS,
  PERSISTABLE_ROOT_KEYS,
  queryKeys,
} from "@/lib/queryKeys";

describe("queryKeys", () => {
  it("defines non-empty readonly tuple keys with unique values", () => {
    const entries = Object.entries(queryKeys);
    expect(entries.length).toBeGreaterThan(0);

    const serialized = new Set<string>();
    for (const [name, key] of entries) {
      expect(Array.isArray(key), `${name} should be an array`).toBe(true);
      expect(key.length, `${name} should not be empty`).toBeGreaterThan(0);
      expect(typeof key[0], `${name}[0] should be a string`).toBe("string");
      const id = JSON.stringify(key);
      expect(serialized.has(id), `duplicate query key value for ${name}: ${id}`).toBe(false);
      serialized.add(id);
    }
  });

  it("aligns PERSISTABLE_ROOT_KEYS with canonical queryKeys root segments", () => {
    const canonicalRoots = new Set<string>(Object.values(queryKeys).map((k) => k[0]));
    expect(PERSISTABLE_ROOT_KEYS.size).toBe(13);

    for (const rootKey of PERSISTABLE_ROOT_KEYS) {
      expect(canonicalRoots.has(rootKey), `unknown persistable root key: ${rootKey}`).toBe(true);
    }
  });

  it("aligns DELTA_TOPIC_QUERY_KEYS entries with canonical queryKeys tuples", () => {
    const canonicalKeys = new Set<readonly string[]>(Object.values(queryKeys));

    expect(Object.keys(DELTA_TOPIC_QUERY_KEYS).sort()).toEqual([
      "alert",
      "copytrade",
      "martin",
      "notifications",
      "plugins",
      "price_alerts",
      "risk",
      "traders",
    ]);

    for (const [topic, keys] of Object.entries(DELTA_TOPIC_QUERY_KEYS)) {
      expect(keys.length, `topic ${topic} should map to at least one query key`).toBeGreaterThan(0);
      const uniqueInTopic = new Set(keys);
      expect(uniqueInTopic.size, `topic ${topic} contains duplicate keys`).toBe(keys.length);
      for (const key of keys) {
        expect(canonicalKeys.has(key), `topic ${topic} references non-canonical key ${JSON.stringify(key)}`).toBe(
          true
        );
      }
    }
  });
});
