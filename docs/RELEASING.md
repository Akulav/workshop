# Versions and releases

Workshop follows the same versioning and release convention as every Akulav web app (AkulavBox, AutoNode, Workshop, GirlfriendAI, e-Management ANSC, Michelle, University Archive).

## Versions

- **[Semantic versioning](https://semver.org/)**: `MAJOR.MINOR.PATCH`. Breaking change (data, configuration or API that no longer works as before) → major; new feature → minor; fix → patch.
- **One version file**, the source of truth: `version` in `Cargo.toml` (commit `Cargo.lock` with it). Settings → About and `GET /api/status` show it. AutoNode deploys from `main`.
- **`CHANGELOG.md`** in the [Keep a Changelog](https://keepachangelog.com/) layout. Work in progress goes under `## [Unreleased]`; a release turns it into `## [X.Y.Z] - YYYY-MM-DD`, with `### Added`, `### Changed`, `### Fixed`, `### Removed` or `### Security` subsections. The newest release is always at the top.
- **The release commit** is titled `vX.Y.Z: <what changed, in a few words>` and tagged **`vX.Y.Z`**.

## Releasing

1. Bump the version file and move the `[Unreleased]` notes under a new `## [X.Y.Z] - YYYY-MM-DD` heading.
2. Check locally: `bash .github/scripts/version.sh` prints the version, or says what disagrees.
3. Commit as `vX.Y.Z: …`, tag `vX.Y.Z`, push the commit and the tag.

Pushing the tag runs [`.github/workflows/release.yml`](../.github/workflows/release.yml):

1. the CI checks run again ([`ci.yml`](../.github/workflows/ci.yml), called as a reusable workflow);
2. `version.sh vX.Y.Z` checks that the tag equals the version file and that `CHANGELOG.md` has that version's section, and prints the section;
3. `gh release create` publishes the GitHub Release with that section as its notes. GitHub attaches **Source code (zip)** and **Source code (tar.gz)** itself;
4. the two archives are downloaded exactly as the release page serves them and their SHA-256 checksums are uploaded as **`<repo>-X.Y.Z-SHA256SUMS.txt`**.

Nothing is compiled on GitHub: Workshop runs from its source.

## Checking a download

```bash
sha256sum -c workshop-X.Y.Z-SHA256SUMS.txt --ignore-missing
```

(On Windows: `Get-FileHash workshop-X.Y.Z.zip -Algorithm SHA256` and compare with the line in the file.)

## CI

[`ci.yml`](../.github/workflows/ci.yml) runs on every push to `main` and every pull request, with two jobs:

- **Version**: the same in every repository, `bash .github/scripts/version.sh`.
- **Checks**: this project's own basic checks: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` with real boxes (`WORKSHOP_SANDBOX_TEST=1`, unprivileged user namespaces allowed on the runner), the release build AutoNode runs, and `node --check web/app.js`.
