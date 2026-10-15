# ADR-0006: Alpha Releases Ship As 0.x GitHub Releases

## Status

Accepted.

## Context

Miso is alpha and expects frequent breaking changes to configuration, the session
format, and CLI flags. Users need prebuilt binaries, and the maintainer wants releases
to need as little hand-written CI as possible. The crate name `miso` is already taken
on crates.io by an unrelated project.

## Decision

- **Versioning.** Plain `0.x` semver. A breaking change (`feat!:` or a
  `BREAKING CHANGE:` footer) bumps the minor version; everything else bumps the patch.
  Pre-release tags such as `-alpha.N` are not used, so `releases/latest` always
  resolves and the installer URL stays stable.
- **Release PRs.** release-plz derives the next version and `CHANGELOG.md` from
  Conventional Commits and opens a release PR on every push to `main`. Merging it
  pushes the `vX.Y.Z` tag. It runs with `publish = false` and
  `git_release_enable = false`.
- **Binaries.** cargo-dist builds on the tag, creates the GitHub Release, and
  generates the shell installer and checksums. Targets: `aarch64`/`x86_64` macOS and
  `aarch64`/`x86_64` Linux **musl**. TLS is rustls with no OpenSSL, so the Linux
  binaries are fully static and independent of the host's glibc.
- **Distribution.** GitHub Releases only, plus `cargo install --git`. No crates.io
  publication, no Homebrew tap, and no code signing yet.
- **Token.** release-plz authenticates with a fine-grained PAT stored as the
  `RELEASE_PLZ_TOKEN` secret (Contents and Pull requests read/write). Tags pushed
  with `GITHUB_TOKEN` do not trigger other workflows, so the default token would
  never start cargo-dist.
- **Compatibility.** Session files from older versions are not migrated. They are
  skipped or rejected with an explicit message and never rewritten or deleted.

## Consequences

- Release notes and the version bump follow commit messages, so commit types must be
  accurate; a missed `!` ships a breaking change as a patch.
- The PAT expires and must be rotated.
- Windows is unsupported until shell execution is.
- Revisit when Miso leaves alpha: add signing, a Homebrew tap, and a stability
  promise for the session format.
