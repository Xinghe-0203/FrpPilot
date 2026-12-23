# Verified native release operation

After the exact intended commit is on `main`, wait for the independent Dependency security audit on that commit. Open GitHub Actions → **Native qualification** → Run workflow, select `main`, enable `publish_release`, and paste the full 40-character current main commit into `expected_sha`. The default manual invocation only qualifies artifacts and does not release.

The release job runs only after all four native builds and real protocol/install lifecycle checks succeed on the same source revision. It checks synchronized release versions, the exact expected artifact set and SHA-256 manifest, and a successful independent security audit triggered by the push to main for that same commit. It rechecks that main still points at the requested SHA before atomically creating the matching stable tag. Existing tags/releases are not overwritten. It then creates a draft release, downloads and verifies the uploaded bytes, rechecks the release tag, and only then publishes. A failure after tag creation requires manual investigation; never force-move the tag or replace published installers.

A pre-existing tag pushed by an authorized maintainer follows the same artifact and exact-commit main security-audit gate. Automatic tag-triggered qualification does not create a second tag. Tag and manual-release runs are serialized as release work and cannot be canceled by ordinary branch builds. The publish job alone receives contents write and actions read permissions.

fnOS is independently qualified and signed before public distribution; native release assets do not include an unsigned FPK.
