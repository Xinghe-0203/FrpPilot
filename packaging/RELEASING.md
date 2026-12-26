# Qualified prereleases and the stable-release boundary

`Native qualification` continues to produce immutable candidate bytes on main. Its historical tag and `publish_release: true` paths deliberately fail while independent Windows cold-boot acceptance remains incomplete. A separate manually triggered **Publish qualified prerelease** workflow can publish those exact audited bytes as a prerelease. It cannot publish a stable or “Latest” release.

## Publish a prerelease

1. Set the canonical package versions consistently and push the reviewed implementation to main. The exact new main SHA must pass **Native qualification** on Windows x64/ARM64 and Linux x64/ARM64 and the independent **Dependency security audit**, both triggered by that push. PR, manual qualification, tag, other-branch and fork artifacts are rejected by the publication workflow.
2. In Actions, select **Publish qualified prerelease**, use the main branch, and enter the full current main SHA as `expected_sha` and the package version without `v`, for example `1.0.1`. The workflow refuses an outdated SHA, mismatched package versions, missing/failed prerequisite runs, an existing tag, or an existing release/draft. No routine tag push publishes a release.
3. The read-only verification job downloads the four `qualified-{platform}-{arch}` artifacts and the matching `qualified-candidate-{run_id}-{attempt}` artifact from the successful native run. It verifies GitHub's artifact archive SHA-256 digests, the exact six asset names, the candidate's main-push/run-attempt provenance, `SHA256SUMS`, and byte equality between the original platform artifacts and candidate bundle.
4. A separate job rechecks current main, prerequisite run identity and the digest of the verification job's handoff. Only this job has `contents: write`. It creates a new tag at the exact SHA and an unpublished prerelease draft, uploads the verified files, downloads all attachments again, and compares their bytes before publishing with `prerelease: true` and `make_latest: false`.
5. The release includes six platform packages, `SHA256SUMS`, `candidate-manifest.json`, and `release-provenance.json`. Its notes explicitly state that Windows x64/ARM64 independent no-login cold boot has **not** been established and that this prerelease is **not production cold-boot acceptance**. If an upload/check fails, the draft may remain unpublished for inspection. The workflow never overwrites or silently resumes an existing tag, asset or draft.

The workflow is restricted to `Xinghe-0203/FrpPilot` on main. Release inputs are passed as environment values, not interpolated into shell commands. Access tokens, signed artifact URLs and external error bodies are not printed. Publication requires an explicit workflow dispatch; this document does not authorize altering an existing public release or tag.

## Stable releases still require independent cold boot

Before adding a reviewed stable-release path, retain private evidence of independently controlled Windows x64 and ARM64 power cycles with no user login, actual external FRP relay, subsequent authenticated UI attachment, and cleanup, following [the cold-boot acceptance procedure](../docs/windows-cold-boot.md). Validate the signed evidence against the exact commit and installer hashes. Native task demand-start, Session 0, screenshots, local tests and synthetic verifier unit tests do not replace that evidence. Changes to the candidate bytes or commit require applicable qualification to be repeated.

fnOS is separate: actual appliance gateway/privilege validation and signing are required before distributing an FPK. Ordinary Linux wrapper tests cannot prove appliance behavior; the prerelease workflow does not include an FPK.

See [verification boundaries](../docs/verification.md), [installation](../docs/install.md), and [Windows independent cold boot](../docs/windows-cold-boot.md). GitHub documents [artifact digests](https://docs.github.com/en/rest/actions/artifacts), [draft publication](https://docs.github.com/en/repositories/releasing-projects-on-github/managing-releases-in-a-repository), and [prerelease/latest flags](https://docs.github.com/en/rest/releases/releases).
