import { describe, expect, test } from "bun:test";

import { createSingleThreadBinding } from "../src/single-thread-binding";
import { requireWasmExports } from "../src/single-thread-runtime";

describe("single-thread WASM exports", () => {
  test("rejects malformed exports with a clear error", async () => {
    const module = await WebAssembly.compile(
      new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]),
    );
    const instance = await WebAssembly.instantiate(module);
    expect(() => requireWasmExports(instance)).toThrow(
      "Invalid single-thread WebAssembly exports: expected memory and alloc, dispatch, output_pointer, and output_length functions",
    );
  });
});

const matcherWithReply = (reply: unknown) => {
  const memory = new WebAssembly.Memory({ initial: 1 });
  const encoder = new TextEncoder();
  let first = true;
  let length = 0;
  const binding = createSingleThreadBinding(
    {
      memory,
      alloc: () => 0,
      dispatch() {
        const response = first ? { ok: true, value: 1 } : reply;
        first = false;
        const output = encoder.encode(JSON.stringify(response));
        new Uint8Array(memory.buffer).set(output);
        length = output.length;
      },
      output_pointer: () => 0,
      output_length: () => length,
    },
    () => {
      throw new Error("Unexpected WebAssembly trap");
    },
  );
  return new binding.RegexSet(["x"]);
};

test("match results require boolean payloads on both paths", () => {
  for (const value of [false, true]) {
    const set = matcherWithReply({ ok: true, value, error: null });
    expect(set.isMatch("x")).toBe(value);
    expect(set._isMatchBuf(new Uint8Array())).toBe(value);
  }
  for (const reply of [
    { ok: true, value: "false" },
    { ok: true, value: 0 },
    { ok: true },
    { ok: true, value: false, error: "conflict" },
    { ok: false, error: 1 },
  ]) {
    const set = matcherWithReply(reply);
    expect(() => set.isMatch("x")).toThrow(TypeError);
    expect(() => set._isMatchBuf(new Uint8Array())).toThrow(TypeError);
  }
  const failed = matcherWithReply({
    ok: false,
    value: null,
    error: "invalid input",
  });
  expect(() => failed.isMatch("x")).toThrow("invalid input");
});
