# Changelog

## 1.1.5

### Patch Changes

- [#334](https://github.com/stella/regex-set/pull/334) [`34afaf8`](https://github.com/stella/regex-set/commit/34afaf8313683094d0b0e01600ffd5d9985500d6) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Accept byte views consistently across native and WebAssembly engines. Align engine diagnostics and validate single-thread match responses.

- [#337](https://github.com/stella/regex-set/pull/337) [`4480516`](https://github.com/stella/regex-set/commit/44805169b7238569ba47bde2596ed4d39fc9ed66) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Update the fallback engine to `fancy-regex` 0.22 and refresh the Rust dependencies.

## 1.1.4

### Patch Changes

- [#329](https://github.com/stella/regex-set/pull/329) [`74818f5`](https://github.com/stella/regex-set/commit/74818f56ac540fae5b2ddbd1c4bae29b93ed8041) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Expose typed bundles to Bun AOT consumers for the native search and Vite plugin entries.

- [#326](https://github.com/stella/regex-set/pull/326) [`4a02eaa`](https://github.com/stella/regex-set/commit/4a02eaaa5de222a2167bbaa1db085da8544214d6) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Use explicit bounds in the pattern parser and offset conversion.

## 1.1.3

### Patch Changes

- [#323](https://github.com/stella/regex-set/pull/323) [`14f00ec`](https://github.com/stella/regex-set/commit/14f00ec899bb91dc406010ec72e256ad4158bac1) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Retry bounded alternatives at the same start when a whole-word match ends early in multilingual text.

## 1.1.2

### Patch Changes

- [#321](https://github.com/stella/regex-set/pull/321) [`089f42d`](https://github.com/stella/regex-set/commit/089f42d1274f8bfdd8206c0049f3b942a9f24a23) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Report every matching pattern index in declaration order from whichMatch, including nested, duplicate and overlapping patterns. Span selection for findIter and replaceAll is unchanged.

## 1.1.1

### Patch Changes

- [#304](https://github.com/stella/regex-set/pull/304) [`59509da`](https://github.com/stella/regex-set/commit/59509da139db5d8c906c6322f3d42c24ebca2573) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Build native and browser ESM packages and their declarations with Bun.

- [#277](https://github.com/stella/regex-set/pull/277) [`1effe8f`](https://github.com/stella/regex-set/commit/1effe8f3558a11189df46823dd8370afa1b55759) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Move the WebAssembly packages to `@emnapi/core` and `@emnapi/runtime` 2.0.0-beta.3 with `@napi-rs/wasm-runtime` 1.2.7.

- [#276](https://github.com/stella/regex-set/pull/276) [`c71325b`](https://github.com/stella/regex-set/commit/c71325b46553d0cbe330cf8a3515e9b834abf63c) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Build the native binding with napi 3.16 and napi-derive 3.7.

- [#276](https://github.com/stella/regex-set/pull/276) [`c71325b`](https://github.com/stella/regex-set/commit/c71325b46553d0cbe330cf8a3515e9b834abf63c) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Update fancy-regex to 0.20 for patterns that need lookaround or backreferences. In Unicode mode, `\xHH` escapes above `0x7F` now match the code point, as they already did for the other patterns; case-insensitive prefilters no longer miss candidates for non-ASCII class ranges.

- [#319](https://github.com/stella/regex-set/pull/319) [`da44d46`](https://github.com/stella/regex-set/commit/da44d46f2bc7c3b140d3544db75ca300d808683d) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Merge native and JavaScript matches in one buffer and inspect only adjacent code points for whole-word fallback searches.

- [#317](https://github.com/stella/regex-set/pull/317) [`5dd3156`](https://github.com/stella/regex-set/commit/5dd3156a9f3fbc2b5e39c266c774e11992525ca6) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Align the WebAssembly loaders and native build tools on emnapi 2.0.0-beta.6 and the N-API WebAssembly runtime 1.3.0.

- [#279](https://github.com/stella/regex-set/pull/279) [`b535407`](https://github.com/stella/regex-set/commit/b5354078b98635a75aa26ca624f905326ce52e66) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Validate single-thread WebAssembly replies before use.

- [#291](https://github.com/stella/regex-set/pull/291) [`d9cceb5`](https://github.com/stella/regex-set/commit/d9cceb542d6e804e38ac346e310707b06f1e45c8) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Raise the Rust core crate's minimum supported Rust version to 1.100 and reject unused Cargo dependencies at build time.

- [#289](https://github.com/stella/regex-set/pull/289) [`28e2535`](https://github.com/stella/regex-set/commit/28e2535cb7583525494624d04526e6531fdca5f9) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Build the native bindings and WebAssembly with Rust 1.100.0.

## 1.1.0

### Minor Changes

- [#235](https://github.com/stella/regex-set/pull/235) [`6d841a1`](https://github.com/stella/regex-set/commit/6d841a1e07aca2588fcd4ade4b269eb9ac5d7183) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Add a single-thread WebAssembly entry with explicit initialization from bytes or a URL, and an optional inline entry for synchronous initialization without I/O.

### Patch Changes

- [#234](https://github.com/stella/regex-set/pull/234) [`7dbd551`](https://github.com/stella/regex-set/commit/7dbd551d83f2ab368ac74ab88ed5d29de97b452e) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Update the WebAssembly runtime to the latest emnapi 2.0 beta. Browser disposal now aborts cleanup calls and terminates workers when a WASI worker crashes.

- [#235](https://github.com/stella/regex-set/pull/235) [`6d841a1`](https://github.com/stella/regex-set/commit/6d841a1e07aca2588fcd4ade4b269eb9ac5d7183) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Build the single-thread WebAssembly artifact in every package build and release path.

- [#263](https://github.com/stella/regex-set/pull/263) [`fd4f87b`](https://github.com/stella/regex-set/commit/fd4f87be652018dbb06ccce284e405fba61eb3dc) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Refresh Bon to 3.10.3 after its release-age quarantine, adopting the fix for cfg attributes on raw-identifier items.

- [#262](https://github.com/stella/regex-set/pull/262) [`94f89ca`](https://github.com/stella/regex-set/commit/94f89ca10b918f317a59c0e6ffe6004039901105) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Refresh the Rust property-test runtime to Proptest 1.12, adopting synchronized panic-hook initialization and persisted-failure reporting fixes while preserving existing generators and regression seeds.

- [#259](https://github.com/stella/regex-set/pull/259) [`273c0dc`](https://github.com/stella/regex-set/commit/273c0dc428c658e71e9ffbc97824c1e159446309) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Refresh build dependencies and generated development environment configuration.

- [#261](https://github.com/stella/regex-set/pull/261) [`977c943`](https://github.com/stella/regex-set/commit/977c943391b1b179f7fa32a48e8dd3d13cddc1b4) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Update the N-API runtime and macro toolchain with native/WASM buffer ownership and teardown fixes, plus compatible Rust dependency patches.

- [#270](https://github.com/stella/regex-set/pull/270) [`ceb72dd`](https://github.com/stella/regex-set/commit/ceb72dd333b2149ac3985794383fb264e42d119c) Thanks [@jan-kubica](https://github.com/jan-kubica)! - The WebAssembly packages use emnapi 2.0.0-beta.2 with `@napi-rs/wasm-runtime` 1.2.6, the runtime release built for that emnapi version. With emnapi 2.0.0-beta.1 and wasm-runtime 1.2.5, the threaded WebAssembly build failed to load in browsers with `Cannot set properties of undefined (setting 'initWorker')`.

## 1.0.9

### Patch Changes

- [#212](https://github.com/stella/regex-set/pull/212) [`aaedfa0`](https://github.com/stella/regex-set/commit/aaedfa0a221e1d442197ce34a8dd5cd5a33b7561) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Preserve backtracked matches from shadowed lookaround patterns.

- [#212](https://github.com/stella/regex-set/pull/212) [`aaedfa0`](https://github.com/stella/regex-set/commit/aaedfa0a221e1d442197ce34a8dd5cd5a33b7561) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Keep ordinary JavaScript word boundaries on the shared DFA path.

- [#212](https://github.com/stella/regex-set/pull/212) [`aaedfa0`](https://github.com/stella/regex-set/commit/aaedfa0a221e1d442197ce34a8dd5cd5a33b7561) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Preserve JavaScript RegExp whitespace, word classes, word boundaries, and escaped backslashes during translation. Unicode RegExp word boundaries use JavaScript word membership independently of the engine boundary option, including Kelvin sign and long-s folding for `/iu`.

## 1.0.8

### Patch Changes

- [#229](https://github.com/stella/regex-set/pull/229) [`b052ed2`](https://github.com/stella/regex-set/commit/b052ed24eeaaf5f8263671b7624b75b80858c3b9) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Publish the current runtime packages to npm.

## 1.0.7

### Patch Changes

- [#191](https://github.com/stella/regex-set/pull/191) [`60bcfb3`](https://github.com/stella/regex-set/commit/60bcfb3bd335673b7b9830e5567412d69efd91dc) Thanks [@jan-kubica](https://github.com/jan-kubica)! - License the packages under Apache-2.0 and update the published license metadata.

- [#202](https://github.com/stella/regex-set/pull/202) [`c8b636a`](https://github.com/stella/regex-set/commit/c8b636a2a5ce840aecb70568c46dbae355417bcf) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Update the napi and bon crates and the WASM runtime build tooling.

- [#225](https://github.com/stella/regex-set/pull/225) [`d97ea5d`](https://github.com/stella/regex-set/commit/d97ea5db37354871ea2ff99491e588b90063c761) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Load the native binding with a static import so `bun build --compile` binaries can bundle it.

## 1.0.6

### Patch Changes

- [#141](https://github.com/stella/regex-set/pull/141) [`0fce2fb`](https://github.com/stella/regex-set/commit/0fce2fb7596dc81bd9d21b8e28f3c6c860c84484) Thanks [@jan-kubica](https://github.com/jan-kubica)! - Update dependencies and Rust quality tooling.

## 1.0.5

### Features

- Windows support: publish the
  `@stll/regex-set-win32-x64-msvc` native binding
  (x86_64). The loader already resolved it; the
  package now exists on the registry.

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [1.0.3] - 2026-06-04

### Changed

- Refresh shared tooling and AI setup (#91)

### Fixed

- Improve large regex set performance (#92)

## [1.0.2] - 2026-06-03

### Changed

- Align Dependabot cooldown to 5 days (#73)
- Pin all third-party actions to SHAs (#75)
- Migrate publish step to npm-publish-hardened
- Bump the actions group across 1 directory with 3 updates (#76)
- Bun deps refresh 2026-05-15 (#78)
- Upgrade fancy-regex + sync CI with siblings (#81)
- Auto-refresh CHANGELOG.md on release (#82)
- Update deps and adopt shared tooling
- Sync shared ai prompts (#89)
- Update dependencies
- Bump oxfmt

### Fixed

- Pass --no-verify in local rust-napi-ci workflow (#79)
- Lookaround-heavy fallback matching (#88)

## [1.0.1] - 2026-04-19

### Changed

- Bump to 1.0.1 (#64)

### Fixed

- Replace Buffer.from with TextEncoder for browser compat (#63)

## [1.0.0] - 2026-04-18

### Changed

- Align provenance maintenance (#56)
- Simplify MIT copyright notice
- Correct license holder casing and fix non-build PR checks (#59)
- Cut 1.0.0 (#62)

### Fixed

- Rerun CLA on PR updates (#57)
- Restore nightly provenance updater (#58)

## [1.0.0-rc.4] - 2026-04-16

### Changed

- Prepare release workflow for trusted publishing (#54)
- Prepare 1.0.0-rc.4 (#55)

## [1.0.0-rc.3] - 2026-04-16

### Changed

- Use shared rust napi ci workflow (#53)
- Init

## [1.0.0-rc.2] - 2026-04-16

### Changed

- Init

[1.0.3]: https://github.com/stella/regex-set/compare/v1.0.2..v1.0.3
[1.0.2]: https://github.com/stella/regex-set/compare/v1.0.1..v1.0.2
[1.0.1]: https://github.com/stella/regex-set/compare/v1.0.0..v1.0.1
[1.0.0]: https://github.com/stella/regex-set/compare/v1.0.0-rc.4..v1.0.0
[1.0.0-rc.4]: https://github.com/stella/regex-set/compare/v1.0.0-rc.3..v1.0.0-rc.4
[1.0.0-rc.3]: https://github.com/stella/regex-set/compare/v1.0.0-rc.2..v1.0.0-rc.3
[1.0.0-rc.2]: https://github.com/stella/regex-set/tree/v1.0.0-rc.2

<!-- generated by git-cliff -->
