# ADR-0006: Releases Ship As Semver GitHub Releases

## Status

Accepted. Amended 2026-12 to start at 0.1.0 and draft a GitHub Release on
each push to `main`.
Amended 2027-01-01: the committed version rises when `MIN_SUPPORTED` does (see
the amendment below).
Amended 2027-01-01: Miso updates itself from these releases (see the second
amendment below).

## Context

Miso still expects breaking changes to configuration, the session format, and CLI
flags. Users need prebuilt binaries and a way to tell which upgrades can break
compatibility. The maintainer wants releasing to be one click with no
tokens to rotate. The crate name `miso` is already taken
on crates.io by an unrelated project.

## Decision

- **Versioning.** Semver derived from Conventional Commits by `scripts/release.sh`.
  The first release is 0.1.0. A breaking change (`type!:` or a `BREAKING CHANGE:`
  footer) bumps the minor during 0.x. Shipping 1.0.0 requires an explicit decision.
  From 1.0.0 onward, breaking changes bump the major. Features (`feat`) always
  bump the minor and everything else bumps the patch.
  Pre-release tags such as `-alpha.N` are not used, so `releases/latest` always
  resolves and the installer URL stays stable.
- **Draft releases.** Every push to `main` replaces the one draft GitHub Release
  with the next version and release notes. The first release has a short introduction.
  Later notes come from commits since the last tag, with breaking changes first.
  Publishing the draft by hand creates the `vX.Y.Z` tag.
  There is no release PR and no `CHANGELOG.md`; the release notes are the changelog.
  The workflow stamps the version into `Cargo.toml` and `Cargo.lock` at build time,
  so the committed version is not bumped per release. It changes only with
  `MIN_SUPPORTED` (amended 2027-01-01).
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
- During 0.x, check the release notes for breaking changes before each minor upgrade.
- Still to do: code signing and a Homebrew tap.

## Amendment 2027-01-01: the committed version and `MIN_SUPPORTED`

**Decision.** A change that raises `MIN_SUPPORTED`, the oldest version a build
talks to (ADR-0015), raises the committed version in `Cargo.toml` and
`Cargo.lock` to the same number. CI still stamps each release's version.
`claude-agent` keeps its own.

**Why.** A build whose version is below its own minimum refuses its own Daemon,
and a build from source has the committed version.

**Consequences.** The release that ships the change must be at least that
version. During 0.x, mark the commit as breaking or `feat`, so that
`scripts/release.sh` bumps the minor.

## Amendment 2027-01-01: Miso updates itself

**Decision.**

- **Release marker.** The release workflow compiles `MISO_RELEASE_TARGET` into its
  binaries. A build without it is a source build, which never checks or updates.
  Versions alone cannot tell them apart, as the committed version is old.
- **Updater.** A release build replaces its own binary with the latest GitHub
  Release: the Daemon does it as `update` in `miso.toml` says, and `miso update`
  does it on demand. The archive must match its checksum and the binary must say
  it is that version before it is renamed into place.
- **Config migrations.** A release that changes a config key ships a built-in
  migration, kept for good, that backs up `miso.toml` and keeps its comments. The
  code comes with the first such change.

**Why.** Nothing told a user that a release existed. The kept migrations let an
update go straight to the latest release, however many it skips.

**Consequences.** Installed builds depend on the redirect of `releases/latest`,
the names of the archive and its checksum, the `miso` entry in the archive and the
output of `miso --version`, so these must not change. The checksum comes from the
same release as the binary: it catches a corrupt download, not a compromised
account. v0.1.0 cannot update itself.
