import * as addon from "../index.cjs";
import browser, { __napiBindingTarget } from "../regex-set.wasi-browser.js";
import type { NativeBinding } from "./core";

// Check the generated named exports independently of the loader's default.
const checkBinding = (binding: NativeBinding) => {
  const patterns = ["browser"];
  const prepared = binding._prepareRegexSet(patterns);
  const set = new binding.RegexSet(patterns, null, prepared.subarray(0));
  const bytes = new TextEncoder().encode("browser");
  return [
    set._enginePathCounts(),
    set._isMatchBuf(bytes),
    set._findIterPackedBuf(bytes),
    binding._uax29Boundaries(bytes),
  ];
};

void [checkBinding(addon), checkBinding(browser), __napiBindingTarget];
