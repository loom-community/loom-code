import { expect, test } from "bun:test";
import { CORE_MILESTONE } from "../packages/core";

test("M0 workspace skeleton is loadable", () => {
  expect(CORE_MILESTONE).toBe("M0");
});
