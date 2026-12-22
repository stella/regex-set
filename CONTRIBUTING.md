# Contributing

Thank you for your interest in contributing to
`@stll/regex-set`.

## CLA

All contributors must sign the
[Contributor License Agreement](https://github.com/stella/cla/blob/main/CLA.md).
You will be prompted automatically when you open
a pull request.

## Development setup

```bash
# Prerequisites: Rust toolchain, Bun
bun install
bun run build       # native module
bun run build:js    # JS/TS entrypoints
bun test            # run tests
bun run test:props  # property tests
bun run lint        # Bun lint and type checking
bun run format      # bun fmt + rustfmt
bunx --no-install stll-rust-policy --check --clippy
bun run rust:hawk   # Rust visibility lints
```

## Pull requests

- One logical change per PR.
- Include tests for bug fixes and new features.
- Run `bun test && bun run test:props` before
  submitting.
- Run `bun run lint && bun run format` before
  submitting.
- Run `bunx --no-install stll-rust-policy --check --clippy`
  before submitting.
- Use [Conventional Commits](https://www.conventionalcommits.org/):
  `feat:`, `fix:`, `chore:`, `docs:`.
- Squash merge is enforced; keep the PR title clean.

## Benchmarks

If your change affects performance, include
benchmark results:

```bash
bun run bench:install   # one-time
bun run bench:download  # one-time
bun run bench:all
```

## Reporting issues

Open a [GitHub issue](https://github.com/stella/regex-set/issues).
For security vulnerabilities, see
[SECURITY.md](./SECURITY.md).

## Rust policy

Edit workspace members, dependencies and package metadata in Cargo manifests.
Put policy exceptions and their reasons in `stll-rust-policy.json`. Generation
replaces TOML comments, so record design notes here.

```sh
bunx --no-install stll-rust-policy                  # generate
bunx --no-install stll-rust-policy --check --clippy # check drift, format, lint
```

Commit the generated files together. CI checks for drift without rewriting them.
Every tracked `Cargo.toml` must be covered; run `git add` on a new manifest
before generating.

`global-min-publish-age` in `.cargo/config.toml` makes Cargo skip crates.io
versions younger than five days when resolving, unless `Cargo.lock` already pins
them.
