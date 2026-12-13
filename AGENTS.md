# Bodhi delivery contract

Use one owner, Issue, branch and isolated worktree per acceptance slice. Preserve
other workers' checkouts, outputs and original failure evidence. Feature and
integration PRs target `dev`; `main` records stable source and published versions.
Follow [releasing.md](docs/releasing.md) for current commands and activation state.
The common phase contract is
[delivery-flow/v1](https://github.com/bigduu/Zenith/blob/main/docs/delivery-workflow.md).

## Phase ownership

- Feature branches own implementation, bug fixes, Unit tests and E2E. Pass the
  current-head checks and review before merging into `dev`. Native tests compile
  once in Cargo's debug/test profile and exercise the resulting assembly; do not
  build versioned installers in feature CI.
- `dev` is the long-lived integration branch. A release owner records its exact
  accepted cut and freezes `release/<40-character-cut-SHA>` at that commit.
- The target release phase only stamps the chosen version, builds/packages each
  supported target once, verifies the resulting artifacts and publishes them.
  It does not rerun Unit/E2E or collect a repair batch. A defect returns to a
  feature branch, passes Unit/E2E into `dev`, and gets a new recorded cut.
- `main` keeps the stable source and version record. Its push/promotion events
  perform no product build or test. A release dispatch may use trusted controls
  from main while building only its selected frozen release source; this is the
  sole release phase, not another main build.
  The version record is the immutable tag, Release assets/manifest/provenance
  and promotion PR/merge references. Never mutate a frozen release head or add
  a post-build JSON source commit to create that record.

The feature workflow implements the first phase. The `release.yml` controller
connects frozen-dev admission (#121) to original-output retention and
publication (#122). It requires the real trusted `main` controller `C`, an
explicit separate product checkout `S`, a confirmed protected-dev PR receipt and
its exact successful feature run. Never relabel GitHub's SHA/ref variables.
The Main admission boundary (#128) verifies completed original publication and
exact Git postimages. Its historical bootstrap proof remains a read-only component.
An unconfirmed merge, including the historical #118 metadata
inconsistency, fails admission even when Git trees match.

The five-target source workflow selects v3 after protected Dev admission. It
requires an accepted five-target CI run and published Bamboo sidecars for those
targets. Historical three-target sources continue to use v2. Preserve
`scripts/release-finalizer.cjs` byte-for-byte
and its frozen v1 fixtures. Select the original evidence schema for recovery,
including v1 for the historical #116 run.

GitHub may copy a successful job into a later attempt without executing it
again. Preserve its original physical job/attempt and logs, and record the latest
logical result separately. Only identical complete job/step execution times can
establish that reuse; a later failure or ambiguous attempt still blocks admission.

The four actual feature source steps record `bodhi-feature-context/v1`: repository,
run, physical attempt, PR, original base/head, actual tested merge and tree. New
schema-2 `bodhi-accepted-dev` admission verifies every original context against
the pinned producer, confirmed normal Dev merge and protected Dev ancestry.
GitHub may return an empty run PR association after merge; only these original
contexts can replace the missing association. A present association must match.
Keep old producer `492770d8` and its source-line parser as historical data only;
it cannot authorize a new release or bootstrap. Never manufacture a context.
`verifyAcceptedDev` performs this read-only source check without a release ref;
it does not authorize Main promotion/bootstrap. The release wrapper additionally
checks the exact frozen `release/<S>` before and after admission. Do not create
a fake release cut merely to inspect an accepted Dev source.

## Main admission

- Main metadata admission uses a Main-base-defined `pull_request_target` job,
  read permissions and checkout of its actual workflow SHA B. Feature
  `pull_request` runs target Dev only. Candidate M cannot replace the trusted
  Main job definition with a same-name stub. Keep the actual Main Target
  ref/SHA at B and prove PR merge M independently from Git/API. Do not
  checkout or execute product S to establish its own authority. The first
  trusted-D bootstrap entrypoint requires separate precise source/hash review;
  do not infer executable authority from PR text, branch/bot names or a manual
  workflow's successful check.
- Bind the trigger event's locator to current API metadata and final fresh
  reads. Locator edits require their own `edited` event check; an old run may
  not authorize a new locator. Candidate P/S/M code is never executed by Target.
- Normal promotion requires the completed original release for its contract, original
  controller/run/jobs, retained reservation/target/publication evidence, actual
  immutable ZIP/file hashes and accepted source/locks. Recovery uses the existing
  publication-only failure route and authenticates original C1 and recovery C2.
  One user-authorized exception replaces the lost 2026.10.31 macOS output;
  its manifest preserves the original failed run, the lost build's real job,
  and the separate replacement run and artifact identities.
  Missing originals, a latest logical failure, replacement bytes or unknown API
  state stop admission. Main never compiles, tests, packages or republishes.
- Main's actual merge M must equal complete S, or complete S overlaid by the
  entire literal controller closure from its current base B. Complete S requires
  an admitted Main-capable producer and the entire controller closure; an
  Alpha release instead retains the entire B closure so future Target admission
  remains available. Preserve M/tree
  separately; C need not be S's ancestor. No per-file mixture or product/lock/
  version exception is allowed. The bootstrap component instead accepts only
  the fixed legacy base plus the complete reviewed control closure from an
  actually accepted new-context Dev D, leaving all other Main entries unchanged.
- Each reviewed CI workflow blob owns its feature evidence graph. Three-target
  admission requires six executed jobs and five-target admission requires eight.
  Main-capable producers also record the skipped Main job on Dev. Never replace
  a real test with a green stub or accept an unregistered producer.

## Inputs and evidence

Feature evidence must finish before dev admission. The source verifier requires
the confirmed PR merge time and all selected physical executions completed
at or before it, then rereads that same merge time. Later logical copies retain
the original physical times; current protection cannot waive a post-merge run.

- Consume the exact published Bamboo and Lotus identities in
  `scripts/bamboo-sidecar-lock.json` and `scripts/frontend-package-lock.json`.
  Download and verify their bytes; never rebuild them as an automatic fallback.
- Use `BAMBOO_SIDECAR_SOURCE=release` and `LOTUS_SOURCE=package` in CI and
  publication. Explicit local source builds remain development commands.
- Keep source manifest versions at `0.0.0`. Stamp the explicit Bodhi version in
  disposable release checkouts only. Distinguish workflow controller, tested
  merge, frozen source and final main merge identities in every receipt.
- Preserve original run/attempt, artifact IDs and hashes. Publication recovery
  reuses the original successful native assets; it does not rebuild them.
- The fixed 2026.11.37 capture recovery may verify the saved Windows ARM64
  output from run 45432961380 attempt 1 and publish its original reservation
  after the recovery controller passes feature admission into protected Dev.
  Require the original emergency archive, exact installer digest and all four
  other retained targets. Record the original build and separate recovery
  identities. The normal Main recovery and admission rules still apply.
- Reserve the final version in the existing GitHub draft and version concurrency
  domain before building. The Tauri hook alone stages upstream artifacts. Each
  supported target builds once, passes static version/architecture/resource and
  existing signing checks, and retains its installer bytes plus job/attempt
  receipt before finalization. Include RPM alongside AppImage/deb.
- A rerun restores successful targets by immutable artifact ID and SHA-256;
  earlier successful siblings keep their original attempts. A recorded
  successful Build with missing/expired output is a hard stop, never permission
  to rebuild it. Classify an unsuccessful build before retrying: source defects
  require feature/dev acceptance and a new cut; an infrastructure retry keeps
  the same source/version. Finalization/recovery execute no product commands.
  An active current selector may revalidate originals after a selector-only API
  failure whose Build/capture/retention steps never ran. Finalization still
  requires the latest logical job to succeed; real Build failures remain fatal.
- Native builders have read permissions only; publisher credentials belong to
  version reservation and finalization/recovery. Preserve original release and
  asset IDs after partial uploads or lost responses. Never delete/overwrite
  conflicting assets to make a rerun pass. Cache contents are not release proof.
- Immediately before publication, recheck the frozen ref/tree, dev protection
  and normal dev ancestry from the original admission. Refuse unknown API state
  or a rewrite; preserve the original manifest and admission identities.
- Controller static checks read the frozen source's browser lock as Git data,
  passing it explicitly to the existing verifiers. Never load source scripts or
  mutate the controller's default lock to validate another product source.
- Keep `Unit Tests` and `E2E Tests` as real aggregates. Failed, cancelled, skipped
  or missing selected jobs must not become a successful admission result.

- Keep Homebrew notification separate from publication. Verify the successful
  Main run and publication step before dispatching the tap scan. The tap owns
  version selection, installation checks, merge and the six-hour fallback.
  Follow [Homebrew delivery](docs/releasing.md#homebrew-delivery) for replay.

## Validation and review

Run `npm run test:build` and the affected native Unit/E2E commands from
[releasing.md](docs/releasing.md#feature-unit-and-e2e). Run `actionlint` when
changing workflows. Record exact source, commands, results and unrun native
platforms in the PR. Debug assembly checks are not a claim that a signed
installer, complete desktop GUI E2E or production release was accepted.

Use Conventional Commits, current-head/base review and actual required checks.
Recheck remote head/base and mergeability immediately before guarded merge.
Never force-push, override protection, dispatch a production release or modify
published tags/assets merely to obtain a green result.
