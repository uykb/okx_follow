import { describe, expect, it } from "vitest";
import { toRollingList } from "../rollingList";

describe("toRollingList", () => {
  it("returns empty array for empty input", () => {
    expect(toRollingList([], 20)).toEqual([]);
  });

  it("assigns sequential #1, #2, #3 numbers", () => {
    expect(toRollingList(["a", "b", "c"], 10)).toEqual([
      { seq: 1, item: "a" },
      { seq: 2, item: "b" },
      { seq: 3, item: "c" },
    ]);
  });

  it("evicts oldest items and shifts newer items down on rolling overwrite", () => {
    const initial = ["n3", "n2", "n1"];
    expect(toRollingList(initial, 3)).toEqual([
      { seq: 1, item: "n3" },
      { seq: 2, item: "n2" },
      { seq: 3, item: "n1" },
    ]);

    const afterNew = ["n4", ...initial];
    expect(toRollingList(afterNew, 3)).toEqual([
      { seq: 1, item: "n4" },
      { seq: 2, item: "n3" },
      { seq: 3, item: "n2" },
    ]);
  });

  it("clamps non-positive limits to 1", () => {
    expect(toRollingList(["x", "y"], 0)).toEqual([{ seq: 1, item: "x" }]);
    expect(toRollingList(["x", "y"], -5)).toEqual([{ seq: 1, item: "x" }]);
  });
});
