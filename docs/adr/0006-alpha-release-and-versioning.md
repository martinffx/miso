# ADR-0006: Releases Ship As Semver GitHub Releases

## Status

Accepted. Amended 2026-12: versioning starts at 1.0.0 instead of 0.x alpha, and
release-plz and cargo-dist, which never shipped a release, are replaced by a draft
release per push to `main`.

## Context

Miso still expects breaking changes to configuration, the session format, and CLI
flags, and users need to see them coming from the version number. Users need
prebuilt binaries, and the maintainer wants releasing to be one click with no
tokens to rotate. The crate name `miso` is already taken
on crates.io by an unrelated project.

## Decision

- **Versioning.** Semver derived from Conventional Commits by `scripts/release.sh`.
  The first release is 1.0.0. A breaking change (`type!:` or a `BREAKING CHANGE:`
  footer) bumps the major; `feat` bumps the minor; everything else bumps the patch.
  Pre-release tags such as `-alpha.N` are not used, so `releases/latest` always
  resolves and the installer URL stays stable.
- **Draft releases.** Every push to `main` replaces the one draft GitHub Release
  with the next version and notes generated from the commit messages since the last
  tag. Publishing the draft by hand creates the `vX.Y.Z` tag; nothing runs after it.
  There is no release PR and no `CHANGELOG.md`; the release notes are the changelog.
  The workflow stamps the version into `Cargo.toml` and `Cargo.lock` at build time,
  so the committed version is not bumped per release.
- **Binaries.** The same workflow builds every target with plain `cargo build`,
  attaches the tarballs (`miso` and the licence files), their SHA-256 checksums and `miso-installer.sh`
  (`scripts/install.sh`) to the draft. Targets: `aarch64`/`x86_64` macOS and
  `aarch64`/`x86_64` Linux **musl**. TLS is rustls with no OpenSSL, so the Linux
  binaries are fully static and independent of the host's glibc.
- **Distribution.** GitHub Releases only, plus `cargo install --git`. No crates.io
  publication, no Homebrew tap, and no code signing yet.
- **Token.** The workflow uses the default `GITHUB_TOKEN`. No tag is pushed by CI,
  so no PAT is needed.
- **Compatibility.** Session files from older versions are not migrated. They are
  skipped or rejected with an explicit message and never rewritten or deleted.

## Consequences

- Release notes and the version bump follow commit messages, so commit types must be
  accurate; a missed `!` ships a breaking change as a patch.
- Every push to `main` builds all four targets, including two macOS runners.
- Windows is unsupported until shell execution is.
- Major versions will climb quickly while config and the session format still move.
- Still to do: code signing and a Homebrew tap.
