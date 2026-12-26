// Exercise the same prepared bytes and diagnostics in every runtime.
/** @param {typeof import("../../src/core").RegexSet} RegexSet */
export const checkEngine = (RegexSet) => {
  const patterns = ["café", "[0-9]+"];
  const direct = new RegexSet(patterns);
  const bytes = RegexSet.prepare(patterns);
  const padded = new Uint8Array(bytes.length + 2).fill(255);
  padded.set(bytes, 1);
  const loaded = new RegexSet(patterns, undefined, padded.subarray(1, -1));
  const counts = loaded._enginePathCounts();
  if (
    !Array.isArray(counts) ||
    counts.length !== 3 ||
    counts.reduce((total, count) => total + count, 0) !== patterns.length ||
    JSON.stringify(counts) !== JSON.stringify(direct._enginePathCounts())
  ) {
    throw new Error("Prepared engine counts differ from direct construction");
  }
  if (loaded.isMatch("") || loaded.findIter("").length !== 0) {
    throw new Error("Unexpected match on empty input");
  }
  const text = "café 42";
  if (
    !loaded.isMatch(text) ||
    loaded
      .findIter(text)
      .map((match) => match.text)
      .join("|") !== "café|42"
  ) {
    throw new Error("Prepared byte view changed the matches");
  }
};
