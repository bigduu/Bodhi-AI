# Publish Bodhi independently

This repository publishes from [release.yml](../.github/workflows/release.yml).
It runs a trusted `main` controller `C` against a separate disposable checkout of
an accepted, frozen dev merge `S`. Bamboo and Lotus Next remain independent
producers; Bodhi consumes their exact committed artifact locks. Zenith is not a
release prerequisite.

For the original migration decisions, see the archived
[delivery plan](https://github.com/bigduu/Bodhi-AI/blob/7bfd15e29b179713a46cc708feb67b1e23ac92d0/docs/delivery-workflow.md)
and [workflow audit](https://github.com/bigduu/Bodhi-AI/blob/7bfd15e29b179713a46cc708feb67b1e23ac92d0/docs/ci-workflow-audit.md).
For component updates, use the [component release guide](component-releasing.md).

## Thin installer contract

The thin controller recognizes v4 from the frozen source's `src-tauri/component-bootstrap.json`. The `bodhi-component-bootstrap/v3` record declares the shell protocol and the official component catalog URL. At startup the shell reads the catalog over HTTPS and selects a compatible Bamboo and Lotus pair. It verifies the downloaded assets against the catalog's sizes and SHA-256 digests.

A thin cut requires a complete published component catalog and a native bootstrap witness from each of the five original feature jobs. Each witness records its target and the catalog sequence and manifest hashes observed after the owned Bamboo process and Lotus entry page are healthy. Admission checks the catalog URL, shell protocol and target for every witness, even if the catalog advanced between jobs.

The v4 native builders use `--features thin-shell --config src-tauri/tauri.thin.conf.json`. Reservations bind the bootstrap record and configuration bytes. Each native builder verifies the installed shell and records its original payload and architecture. Finalization retains those receipts and publishes `bodhi-release-v4.json`. Recovery selects the original evidence schema and reuses its bytes. Main promotion verifies the original outputs and bootstrap witnesses with read-only access.

Bundled five-target releases use the v3 contract. Recover older releases with
their original controller, workflow snapshot and evidence schema.

## Feature Unit and E2E

Feature and integration PRs target `dev`. The [CI workflow](../.github/workflows/ci.yml)
runs Unit and E2E there; it does not run on main pushes or build installers.
`Unit Tests` aggregates Node script tests and the five native test jobs. `E2E Tests`
aggregates those same native jobs after their actor, static frontend and browser
checks. Each native job stages the locked Bamboo/Lotus inputs once and invokes
Cargo once in its debug/test profile. No second shell build or Tauri packaging
job is required for those tests.

Bodhi pins Rust 1.99.1 in `rust-toolchain.toml` for feature tests and installer
builds. The resource staging helper handles Cargo 1.99 and 1.100 layouts
with the locked `tauri-build` 2.5.6. A toolchain update goes through the
normal native feature and installer acceptance.

Run the script Unit suite locally with:

```sh
npm run test:build
actionlint .github/workflows/ci.yml
```

For native Unit/E2E, install the accepted frontend package and use the current
host's target. The matrix includes macOS ARM64, Linux x64 and ARM64, and Windows
x64 and ARM64. The Bash example below stages debug test resources.

```sh
native_target="$(rustc -vV | sed -n 's/^host: //p')"
frontend_version="$(node -p "require('./scripts/frontend-package-lock.json').packageVersion")"
npm ci --prefer-offline --no-audit
npm install --no-save --ignore-scripts --package-lock=false "@bigduu/lotus-next@$frontend_version"
export LOTUS_SOURCE=package BAMBOO_SIDECAR_SOURCE=release
export BAMBOO_SIDECAR_TARGET="$native_target" TAURI_ENV_TARGET_TRIPLE="$native_target"
export APPLE_SIGNING_IDENTITY=-
npm run build:sidecar:dev
cargo test --locked --manifest-path src-tauri/Cargo.toml --target "$native_target"
npm run verify:assembly -- "$native_target" --assembly=debug
node scripts/sidecar-bundle-smoke.cjs "$native_target" --assembly=debug
node scripts/browser-bundle-smoke.cjs "$native_target" "target/$native_target/debug/browser-runtime"
```

On Apple Silicon, the required debug assembly verification also runs the
AppKit assembly, desktop and browser-tool Python tests and typechecks the
Swift browser host with warnings treated as errors. A failure stops the native
job. This keeps the feature workflow recognized by the Main controller.
Historical AppKit workflow receipts still require their standalone step.

The debug checks require the actual sidecar, frontend and browser files copied by
that Cargo invocation. Missing or changed debug output fails; a staged input or
an old release bundle is not a fallback. These tests exercise the real actor,
HTTP/static-dir and browser chain, not the complete desktop GUI.

Bodhi accepts the flat build-script `OUT_DIR` used through Cargo 1.99 and the
nested package/hash directory introduced in Cargo 1.100. With the pinned
`tauri-build` 2.5.6, Cargo 1.100 stages Tauri's resources one level below the
profile directory. The build script synchronizes the generated frontend,
browser runtime and Bamboo sidecar into the final Cargo target/profile in both
unified and split build directories.

### ARM64 browser runtime acceptance

The [ARM64 browser workflow](../.github/workflows/arm64-browser-runtime.yml)
runs the bundled-browser smoke on Linux ARM64 and Windows 11 ARM64 for changes
to browser runtime inputs. It verifies the browser host from Bodhi's published
Bamboo lock and launches it with bundled Node and Chromium against a loopback
page. This check covers the browser runtime. The installer and same-target
Bamboo sidecar rollout is tracked in [Bodhi #225](https://github.com/bigduu/Bodhi-AI/issues/225).

Both targets use native ARM64 Node from the pinned Node distribution. Linux
uses the ARM64 Chromium Headless Shell archive from the pinned Playwright
revision. Staging normalizes the archive's executable and resource directory to
the same layout as the other bundled browsers. Windows 11 ARM64 uses the pinned
Chrome for Testing x64 Headless Shell under Windows x64 emulation. The runtime
checks Node as ARM64 and Chromium as x64 on that target. The archive digests and
the final file inventory are bound in the ARM64 browser runtime receipts.

## Bamboo-only updates

In a Bodhi build with the published Lotus Next package, open **Help → 安装 Bamboo
内核更新…** and select the JSON compatibility receipt supplied by the maintainer.
Bodhi downloads and verifies the published binary in the background. The update
stays pending until you open **Help → 应用 Bamboo 内核更新…** and confirm all
interactive and background tasks have finished and new submissions are paused.
Bodhi moves the existing window to a bundled transition page, waits for the old
Bamboo process to exit and acquires a fresh profile lease before starting the
new one on the same port. Bodhi returns to the previous page once the new
process serves the verified frontend. If opening the transition page fails and
the old kernel still verifies, Bodhi restores the original page. After a
failed handoff, the transition page remains available in the same window for a
retry. A pending download also stays pending across a Bodhi relaunch.

Import the same receipt again to repair a damaged copy of that version. If a
confirmed switch fails after the old process has stopped, retry the approved
version from the same menu. Bodhi retains the minimum version with the profile.
For a repair during an initial startup failure, reopen Bodhi after reimporting
the receipt.

The receipt approves a specific transition from the currently running Bamboo for
one Bodhi release and one Lotus manifest. Before distributing it, validate that
exact transition with the published target binary, the existing browser runtime,
and a populated copy of the Bamboo data directory. Cover opening existing sessions
and Work records, serving Lotus and launching the bundled browser host. Keep the
acceptance evidence with the receipt. If the candidate needs different browser
host files or an incompatible change to the shell or data, deliver it through the
normal Bodhi feature and release process.

```json
{
  "schemaVersion": 1,
  "bodhiVersion": "<Bodhi version>",
  "lotusManifestSha256": "<manifestSha256 from that Bodhi release's frontend-package-lock.json>",
  "fromBambooVersion": "<currently running Bamboo version>",
  "bambooVersion": "<approved newer Bamboo version>",
  "sourceRevision": "<sourceRevision from the selected official sidecar manifest>",
  "manifestSha256": "<SHA-256 of that official sidecar manifest>"
}
```

Distribute the receipt from a trusted project source. It supplies the compatibility
decision and a digest that selects the exact published `bamboo-sidecars-v2.json`
or `bamboo-sidecars-v3.json` asset. The manifest's schema must match its filename.
Both use the same receipt format. During staging, Bodhi verifies the executable's
size, SHA-256 and native header without running it. After the owned Bamboo
process binds its port, Bodhi checks `/api/v1/health`, requires `/readyz` to
report `ok` and the exact selected or bundled version, and verifies the Lotus
index before opening the workspace. A failed download leaves the current
selection in place. Bodhi keeps
the selection and minimum started Bamboo version with the data profile. Keep
its `.bodhi-kernel` directory when moving or restoring a profile. If the
selected artifact is missing, import the same receipt to repair it, or use a
Bodhi build carrying a compatible newer kernel. Give concurrent
Bodhi instances separate `BAMBOO_DATA_DIR` values and ports. A standalone CLI
that opens the same profile needs a compatible kernel version. Use a separate
profile for standalone writers that run concurrently or use an older kernel.

For GitHub downloads, Bodhi checks the selected release's
`bamboo-executable-downloads-v1.json` for a native `.gz` asset. The
manifest identifies the approved Bamboo source, version and executable
manifest. Bodhi verifies the archive's size and hash, then limits expansion to
the approved executable size and checks the expanded SHA-256 before the
native header check. Missing or unavailable companion metadata and HTTP
404 from a compressed asset fall back to the raw GitHub executable. Invalid
metadata or archive bytes stop staging. Selecting npm continues to try the npm
package first.

The macOS ARM64, Linux x64 and Windows x64 feature jobs start Bamboo 2026.11.19
from its published V2 manifest. The Linux ARM64 and Windows ARM64 jobs start
Bamboo 2026.11.22 from its published V3 manifest. All five upgrade to the
published kernel in the assembly's Bamboo lock, using the staged Lotus package
and the assembly's verified browser host.
The test uses the same managed process, profile lease and update
code as the desktop shell. It rejects an incorrect manifest digest and a stale
confirmation, keeps the first process open during staging and a failed page
transition, and blocks the switch while an
inherited profile lease remains. After that lease is released, it switches on the
same port and reads back the session created before the upgrade. For the same
local check, run the native commands above with `LOTUS_SOURCE=package` and
`BAMBOO_SIDECAR_SOURCE=release`.

## Delivery policy and cutover

The shared target flow is feature Unit/E2E → accepted `dev` → frozen
`release/<cut-SHA>` → stable `main`. Fixes belong to feature branches. Release
selects an explicit version and builds/packages each final target once; it does
not rerun Unit/E2E or accumulate a repair batch. A defect requires tested dev
admission and a new cut. Main keeps stable source and the immutable version
record (tag, Release manifest/provenance and promotion references). Main
push/promotion events perform no product build/test, and there is no post-build
source-record commit. A trusted main-ref controller may execute the release
dispatch for its selected frozen source; the controller ref does not create a
second product build phase.

Feature CI is implemented. The v2 release path now connects
`scripts/release-source.cjs` to source admission and output retention. Admission
keeps trusted controller `C`, accepted dev merge `S`, PR base/head and actual
tested snapshot `M` distinct. New admission uses schema 2, kind
`bodhi-accepted-dev`. It requires a confirmed GitHub PR merge, normal merge
parents, tested/accepted tree equality, exact successful Unit/E2E jobs and
protected Dev ancestry. `verifyAcceptedDev` checks that source without a release
ref; the release wrapper `admitFeature` additionally requires `release/<S>` to
point to `S` before and after verification. The historical #118 open/merged-false
state remains a negative case; a matching Git tree does not supply a merge receipt.

Admission also requires the confirmed PR merge timestamp. Every required
physical job, including the Unit/E2E aggregates, must have completed at or
before that timestamp. The final PR readback must preserve it. A copied logical
success may appear later while retaining the original execution; an actual
post-merge test run cannot supply feature-before-dev evidence. The source proof
records the verified merge time without changing the context writer or schema.

The Node job and every native job run the same literal, byte-pinned workflow
source step immediately after checkout, before staging or tests. It uses only
Node built-ins and Git; it never loads a candidate source module to record its
own identity. This records the actual clean merge and
its raw parents, including in a shallow checkout, without changing `GITHUB_*`.
Each original log contains one `Feature source:` line and one canonical bounded
`Feature context:` record with schema `bodhi-feature-context/v1`, repository,
run ID, physical attempt, PR, base/head, actual merge `M` and tree. Admission
requires all source records to agree with their original job/attempt and API
source evidence. The accepted `S` and tested `M` remain distinct commit identities.

GitHub can return `run.pull_requests=[]` after a real PR merge. Only the new
explicitly pinned producer's original context supplies that missing link. If an
association is present it must still match exactly; missing API fields, conflicting
or multiple contexts and unknown workflows reject admission. The old producer
`492770d810a8c51df8f63057ed95f1446426c7c6` has no original PR context and cannot
authorize a new release/bootstrap, even if its tests passed. Its historical
source-line parser remains available as data, without a fallback into the new
schema. No real v2 run or manifest existed when this evidence contract changed;
historical v1 publication/recovery and frozen workflow bytes remain unchanged.
Do not create a fake release ref to run the accepted-Dev verifier. A successful
source check alone does not authorize Main bootstrap or promotion.

`verifyPublished` remains a structural component. The prepared
`scripts/main-admission.cjs` authenticates its real controller/run, original
source, jobs, retained bytes and publication before authorizing an exact Main
postimage. Its bootstrap component does not activate the first trusted-D
entrypoint, protection or production. Those remain separate Ops. Main receives
stable source and references to the immutable published record, without a new
source JSON file or another build.

Successful jobs copied by GitHub into a later attempt keep their original
physical job/attempt and source logs in the proof. The latest logical job is
recorded separately and must pass; matching complete execution/step timestamps
are required before recognizing a copy. Different executions, missing times,
same-attempt ambiguity and later failures cannot be hidden as reuse.

## Prepare and dispatch after activation

Keep source manifests at `0.0.0`. Land fixes and lock updates through feature
Unit/E2E into protected dev, select the exact accepted merge, and freeze
`release/<40-character-cut-SHA>` without later repair commits. A defect found
while packaging goes back through feature/dev and gets a new cut.

The selected source owns both upstream identities:

| Lock | Fixed identity |
|---|---|
| `scripts/bamboo-sidecar-lock.json` | Exact published version/source, full embedded native target contract and manifest SHA-256; executable and browser-host bytes |
| `scripts/frontend-package-lock.json` | Exact `@bigduu/lotus-next` package/version, clean source, universal manifest and resource digests |

There are no upstream version overrides, moving `latest`, source rebuild
fallbacks or Zenith tag requirements. Accept updated artifacts in a separate
reviewed lock change.

Use an unused numeric `YYYY.M.N`
(month 1–12, counter 1–65535) and the actual confirmed PR/run/attempt:

```sh
gh workflow run release.yml -R bigduu/Bodhi-AI --ref main \
  -f expected_source_sha=<EXACT_ACCEPTED_DEV_MERGE> -f bodhi_version=YYYY.M.N \
  -f feature_pull_request=<CONFIRMED_DEV_PR> \
  -f feature_run_id=<SUCCESSFUL_FEATURE_RUN> -f feature_run_attempt=<EXACT_ATTEMPT>
```

The workflow keeps actual `GITHUB_SHA`/`GITHUB_WORKFLOW_SHA` as `C`; `S` is an
explicit checkout and receipt field. It reserves the version before any formal
build in the existing GitHub draft plus shared per-version concurrency group.
It records source admission, selected lock hashes, controller, run, original
preflight job and attempt in `bodhi-v<SCHEMA>-reservation-<RUN_ID>`. A
collision with an older or current draft,
final release or tag stops before building. A lost create
response is resolved by readback, without a second reservation request. If a
reservation exists but its original admission artifact was never retained,
stop rather than inventing admission or replacing the reservation.

See the [archived Bamboo 14 and 15 verification records](https://github.com/bigduu/Bodhi-AI/blob/7bfd15e29b179713a46cc708feb67b1e23ac92d0/docs/releasing.md#first-package-using-the-published-bamboo-14-baseline)
for the October 2026 TLS findings and the subsequent repair.

## Original target outputs and publication

Each native job reads the reserved source/version and selected locks, then
stamps only its disposable `S` Cargo manifest, Cargo package-lock entry and Tauri
configuration. Source commits keep their placeholders. The Tauri hook alone
stages the published Bamboo executable/browser host, exact frontend and browser
runtime; there is no preceding second staging or upstream source build.

| Runner | Target | Original installer files |
|---|---|---|
| `macos-latest` | `aarch64-apple-darwin` | DMG and app tar.gz |
| `ubuntu-22.04` | `x86_64-unknown-linux-gnu` | AppImage, deb and RPM |
| `windows-latest` | `x86_64-pc-windows-msvc` | NSIS exe |
| `ubuntu-22.04-arm` | `aarch64-unknown-linux-gnu` (v3) | AppImage, deb and RPM |
| `windows-11-arm` | `aarch64-pc-windows-msvc` (v3) | NSIS exe |

On Linux, the publisher's `npm run tauri:build` command with an explicit AppImage
bundle and a matching `BAMBOO_SIDECAR_TARGET` in release mode configures the
locked Tauri CLI's linuxdeploy process to preserve the staged Bamboo executable
and browser runtime. linuxdeploy skips stripping and delegates RPATH reads and
other RPATH writes to the runner's `/usr/bin/patchelf`. The existing Tauri build
hook stages the exact published inputs before the native build.

Admitted feature CI owns Unit/E2E actor and browser runtime smoke. The release
phase retains static upstream/resource checks,
shell architecture, package version/architecture and the existing macOS
signature verification. macOS still uses the existing ad-hoc signing override;
this change does not add notarization or claim a distribution certificate.
Controller verification reads the browser lock from the immutable `S` Git blob
and passes that data through staged and bundled checks. It does not execute an
`S` module or change the controller's default browser lock.

Before finalization, each successful target uploads a flat immutable artifact
`bodhi-v<SCHEMA>-target-<RUN_ID>-<TARGET_ATTEMPT>-<TARGET>` with its installer bytes
and `target-receipt.json`. The receipt binds the reserved source/controller/
version by hash, original job ID/attempt, static checks, all filenames, sizes and
SHA-256 values. RPM is retained alongside the other Linux outputs. Artifact
metadata binds run/controller, creation window, immutable artifact ID and ZIP
digest. Restore verifies the downloaded ZIP digest, exact flat entry set and
individual file hashes, preserving original bytes.

Builders have no publisher token. Finalization runs only controller code on
Ubuntu, restores the target artifacts by immutable IDs and uploads their
original installers to the reserved draft. It keeps already-uploaded asset
IDs when bytes match and refuses conflicts; it never deletes or overwrites an
asset. It then attaches the contract's manifest with source admission, controller,
version, source lock hashes, original run/job/attempts, artifact identities and
installer asset identities. v2 has six installers and `bodhi-release-v2.json`.
v3 has ten installers and `bodhi-release-v3.json`. A separate immutable evidence
artifact binds the manifest hash and asset ID plus the complete asset set before
publication.

Publication revalidates that retained evidence, promotes the same release ID to
`app-v<VERSION>` targeting `S`, and verifies the unchanged IDs/hashes and final
tag. Immediately before PATCH it rechecks the frozen ref/tree, protected-dev
policy and source ancestry, allowing normal dev advancement while refusing a
rewrite or unknown API state. This refresh does not rewrite the original
admission or manifest. A lost upload or PATCH response reads back the same identity; it does not
blindly retry a write. Finalization and recovery run no Cargo, Tauri or Vite
commands. Retention is 90 days, subject to repository limits; expired original
outputs are a hard stop.

### GitHub Release notes

The v3 finalizer generates Markdown with change subjects, linked Git commits,
the complete source comparison and the exact bundled upstream versions. It
retains the generated text with the publication evidence so recovery uses the
original notes. The versioned reservation block at the end of the body keeps
the original JSON receipt available to Main admission.

The format becomes active when the controller that reads it reaches Main
through the normal promotion. Published releases from JSON-only controllers
can carry additional notes in their Release-associated Discussion.

### Homebrew delivery

After a successful publication or recovery on protected Main,
[notify-homebrew.yml](../.github/workflows/notify-homebrew.yml) checks the
completed run and its publication step, then requests a scan on
[homebrew-tap](https://github.com/bigduu/homebrew-tap/actions/workflows/update-tap.yml).
The tap selects the latest stable release, checks the download and audits the
candidate before merging. Its six-hour scan stays enabled if notification fails.
Notification runs separately so a tap outage cannot fail a completed release.

Set the Bodhi Actions secret `HOMEBREW_TAP_DISPATCH_TOKEN` to a fine-grained
token scoped to `bigduu/homebrew-tap` with Actions read and write. Only the
dispatch step uses this secret. After initial deployment or a missed notification,
replay the successful publication run ID from Main without rebuilding anything.

```sh
gh workflow run notify-homebrew.yml --repo bigduu/Bodhi-AI --ref main \
  -f release_run_id="$RELEASE_RUN_ID"
```

## Rerun or recover without replacing successful outputs

At the start of target selection, a running job can observe its original
publisher as `queued`. The selector reads again every ten seconds for up to
twelve retries. Each read must identify the same run, attempt, controller,
source and version with no conclusion. Selection requires `in_progress`.
Other states, mismatched evidence and API errors stop the selector. This wait
does not apply to capture, publication, recovery or earlier Main controllers.

For a failed job, first classify the failure. A product defect requires a new
feature/dev acceptance and frozen cut. An infrastructure failure may rerun
failed jobs in the same run/source/version after diagnosis. A target with no
successful Build may retry; a recorded successful Build must have its retained
original files. Missing, expired, ambiguous or changed files stop rather than
being rebuilt. Earlier successful siblings retain their original job/attempts;
a later attempt never relabels them. Even a full rerun selects those originals
and skips toolchain/dependency installation, compilation and packaging.
If a later selector alone failed before Build/capture/retention ran, a current
active selector may retry verification of the original bytes. The finalizer
still waits for that latest logical job's success. A real later Build failure,
second physical build or missing original output cannot use this exception.

A finalizer failure before publication evidence is retained can rerun that
failed finalizer in the same run. Partial uploads keep their original asset IDs.
After the evidence upload, use the original schema (2, 3 or 4) if **Publish the
original draft** was the sole failing finalizer step:

```sh
gh workflow run recover-release.yml -R bigduu/Bodhi-AI --ref main \
  -f evidence_schema=<ORIGINAL_SCHEMA> -f release_run_id=<ORIGINAL_RUN> \
  -f release_attempt=<FAILED_FINALIZER_ATTEMPT> \
  -f expected_source_sha=<ORIGINAL_FROZEN_SHA> -f bodhi_version=<ORIGINAL_VERSION>
```

Recovery authenticates the original controller/run and exact finalizer attempt,
source-admission artifact, original target jobs/attempts and immutable file IDs/
hashes. It downloads the retained publication evidence by ID and promotes only
the unchanged original release. If GitHub published it after a lost response,
recovery confirms it without another PATCH. A newer recovery controller keeps
its own actual GitHub identity and never impersonates the original controller.

For 2026.11.37 only, the Windows ARM64 installer was built and saved before
PowerShell crashed while reading its version. Recover its exact archive and
the four other verified targets from the original run. Dispatch from protected
Dev after the recovery controller is admitted there through its feature PR:

```sh
gh workflow run recover-release.yml -R bigduu/Bodhi-AI --ref dev \
  -f evidence_schema=4 -f release_run_id=45432961380 -f release_attempt=1 \
  -f expected_source_sha=84a0181d5875a6b91cd847e060e9255a56a378bf \
  -f bodhi_version=2026.11.37 -f expected_controller_sha=<ACCEPTED_DEV_MERGE> \
  -f controller_pull_request=<DEV_PR> -f controller_ci_run=<FEATURE_RUN> \
  -f controller_ci_attempt=<SUCCESSFUL_FEATURE_ATTEMPT>
```

The controller checks its admitted Git tree and validates the saved Windows
package, including its ARM64 shell, PE version and installer payload. The
published manifest records the original build job and archive alongside the
recovery run and its separate Dev admission evidence. The recovered release's
Main promotion requires separate read-only admission through the trusted
Main controller. [Bodhi #350](https://github.com/bigduu/Bodhi-AI/issues/350)

For historical v1 runs, including #116, select `-f evidence_schema=1` with their
original run/attempt/source/version. The byte-pinned v1 helper and frozen workflow
fixtures preserve all historical native runtime gates and publication-only
recovery rules. v1 has six release assets; v2 has those same six plus its manifest.
There is no schema fallback or conversion of old runs into v2 evidence.

Local policy/fixture tests and ZIP/Git CLI checks are not native installer,
three-OS signing, production publication or main-promotion evidence. Verify
those separately on the exact reviewed activated controller and admitted source.

## Prepared read-only Main boundary

Feature PRs target Dev. Their exact CI workflow blob selects six executed jobs
for three targets or eight for five. Main-capable CI includes the known **skipped**
`Main Admission` job on Dev. The original context writer and schema are the same
across the reviewed graphs. Unknown graphs, missing tests,
successful Main stubs or executed Main steps in feature evidence reject admission.

Main metadata admission uses `pull_request_target` for Main, whose workflow/job
definition comes from the trusted base, and selects only `Main Admission`.
Feature `pull_request` triggers target Dev only. Candidate workflow edits or
same-name stubs do not replace the Target definition. All feature producers and
aggregates skip by event/base. There is no Main push producer, toolchain/cache restoration, npm
installation, Unit/E2E, compiler, installer packaging or publication in that
path. The job checks out its actual trusted `github.workflow_sha` B with read
permissions; it never checks out or executes candidate P/S/M scripts. Its real
Target `GITHUB_REF`, `GITHUB_SHA` and workflow SHA stay on Main B. Merge M is
proved independently from the PR/API, while the release's original controller
C and frozen product S retain their own roles. REST run/job `head_sha` and
`head_branch` identify candidate P, not the workflow-definition B; both sides
are independently matched without relabelling the runtime environment.

The normal verifier requires a completed original release and all assets for its
contract. It authenticates C in Main history, the fixed release workflow blob,
actual run/attempt, original preflight reservation, each native physical build
and latest logical result, immutable artifact IDs/ZIP digests/flat inventories/
file hashes, original assembler, retained publication evidence, manifest and
asset IDs/digests, tag→S, both source lock bytes and actual accepted Dev context.
It does not require C to be S's ancestor. It refuses missing/expired originals
and never repairs assets or rebuilds them. The existing publication-only failure
followed by successful `recover-v2` on the historical controller or
`recover-original` on the newer controller is also checked read-only, including
C1/C2 and original versus projected jobs.

PR text supplies one locator, not proof. A normal promotion uses this form with
actual immutable identities:

```text
<!-- bodhi-main-locator/v1
{"mode":"promotion","source":"<40-character-S>","version":"2026.10.30","releaseId":123,"runId":456,"attempt":1}
-->
```

For original-output recovery add `"recovery":{"runId":789,"attempt":1}`; `runId`
and `attempt` at the top still identify the original release. All values are
reconstructed and matched against real API evidence. `edited` events rerun the
metadata gate; the trigger locator must match current API metadata and the final
fresh read, so an old result cannot authorize an edited locator. Do not use a manual
workflow result as a replacement for the required PR check.

The actual Main merge M must have the current B/head parents. Its complete
postimage must equal S, or S overlaid by the **entire** literal control closure
from B. Complete S is permitted only for a recognized Main-capable producer
with all eleven control paths as regular `100644` blobs, including the Target
workflow and `main-admission.cjs` entrypoint. Alpha publication stays valid, but
Alpha promotion must preserve the whole B closure; it cannot remove future Main
admission. Partial mixtures, product edits, stamped versions, lock exceptions,
unlisted entries and mode changes reject admission. M and its tree are recorded
separately; an overlay is never described as the source that was compiled.
PR head/base and locator, Main protection, original/recovery run identities,
Release/reservation/manifest/assets, frozen ref, tag and protected Dev history
are re-read before success.

The [one-time bootstrap proof](https://github.com/bigduu/Bodhi-AI/blob/7bfd15e29b179713a46cc708feb67b1e23ac92d0/docs/releasing.md#prepared-read-only-main-boundary)
applies only to the legacy Main base. Use the promotion locator above for releases.

## Fork PR testing

The fork-capable feature producer runs on the original PR's GitHub merge ref
after normal GitHub Actions approval, with a read-only token, no checkout
credentials, and no access to the same-repository npm, Cargo or sidecar caches.
It checks the same Node and five native targets as a same-repository PR. It
does not change the protected checks on Dev or allow a fork to run Main admission,
sign an installer or publish a release.

Install the backward-compatible verifier on the trusted release controller
before enabling the new producer on Dev. The old producer and its historical
receipts remain valid; only the explicitly pinned fork-capable blob may
provide fork evidence. Release admission compares the originating repository
ID from the PR and GitHub run, the exact merge tree, and all selected physical
jobs. A real fork PR plus a read-only accepted-Dev receipt are required for
rollout verification; local fixtures alone are not rollout evidence.

## Bamboo desktop on Apple Silicon

This preview puts Lotus Kit, NSH AppKit, an API-only Bamboo process, native file
pickers and a dedicated Chromium in `Bamboo.app`. The interface runs without a
Node executable, WebView or web distribution. NSH runs the compiled application
bundle. Chromium is an out-of-process browser for the active chat. The client
uses the engine's authenticated page identity and frame protocol for that page.
The older Bodhi and standalone packages keep their own identities and data.

### Local assembly

Use trusted checkouts of Lotus Next and Bamboo-agent with the managed browser
changes, NSH 0.11.1 with its matching Mac runtime, Rust and the Xcode tools.
The following commands use separate new output paths. Build the local engine
in its own repository.

```sh
BAMBOO_FRONTEND_BUILD_MODE=api-only cargo build --locked -p bamboo-agent --bin bamboo
```

Build the desktop input from Lotus Next. For the prebuilt NSH runner, set
`NSH_RUNTIME` to the directory containing `macos/nsh-macos-app`.

```sh
python3 native/package-macos.py --bamboo --version 2026.12.1 --build 1 /tmp/BambooClient.app
```

From `native-macos` in this repository, fetch the original [Chromium snapshot](https://storage.googleapis.com/chromium-browser-snapshots/Mac_Arm/1778589/chrome-mac.zip).
Pass the expected SHA-256 of your trusted local engine. The assembler checks
the pinned browser archive before extraction and rejects engines that ignore
the private browser configuration. It stages a separate application and
archive without modifying the installed app.

```sh
python3 desktop.py --client /tmp/BambooClient.app --chromium /tmp/chrome-mac.zip \
  --engine "$ENGINE" --engine-sha256 "$EXPECTED_ENGINE_SHA256" /tmp/BambooPreview
```

The preview uses an ad hoc signature and a development snapshot of Chromium.
Use disposable test accounts. The desktop has its own data under
`~/Library/Application Support/com.bamboo.desktop`. The command above builds
an independent preview for a **new profile**. Keep the previous app and data.

### Native profile handoff

The AppKit preview can start empty or take an independent copy of supported
history from **the default Bodhi profile on this Mac**. The older desktop and
its updater keep their normal defaults. There is no background migration or
synchronization. Keep both apps, the original profile and a separate backup.

#### Build a preview for a specific release pair

Use the exact public Bamboo executable and the two independently reviewed
publisher archives for the active releases. Verify the npm registry
`dist.integrity` SHA-512 values of the original `@bigduu/bamboo-agent`
launcher and `@bigduu/lotus-next` tarballs before use. Verify the Apple
Silicon executable against the published Bamboo sidecar manifest.
Use the unmodified tarballs as `BAMBOO_TGZ` and `LOTUS_TGZ`. Never derive
the expected release identity from a profile or a local component journal.

```sh
PAIR=$(python3 -B handoff_pin.py "$BAMBOO_TGZ" "$LOTUS_TGZ")
python3 desktop.py --client /tmp/BambooClient.app --chromium /tmp/chrome-mac.zip \
  --engine "$ENGINE" --engine-sha256 "$EXPECTED_ENGINE_SHA256" \
  --handoff-pair-sha256 "$PAIR" /tmp/BambooHandoffPreview
```

The helper reads publisher manifests without extracting or running either
package. The digest covers both public release objects, including the
runtime and frontend identities. The host embeds this digest at assembly.
An absent or different pair stops handoff with `version`. Use a preview
that supports your installed pair. A source build with the same version
usually has different bytes. The preview flag is unavailable to `--release`.

#### Before starting the preview

1. Finish pending sends, questions, approvals, delegated work and scheduled
   runs in Bodhi. Save unsent text and attachments separately. The engine
   cannot see WebView drafts or pending input stored by the interface.
2. Quit the desktop clients and any standalone Bamboo process. Let shutdown
   finish. Never remove a lock, retry a pending send, or force a stopped
   state to make inspection pass.
3. At first launch choose **New profile** for an independent empty profile,
   or **Inspect** before starting the engine. Inspection reads `~/.bamboo`.
   If you use a custom `BAMBOO_DATA_DIR`, keep using Bodhi with that directory.
   Choosing New reserves the preview profile and prevents a later import into it.
4. Check the engine version and counts for projects, sessions, attachments
   and any attached side chats. The session count includes children.
   Allow space for **two copies** of the displayed history bytes plus working
   space for new indexes. Review exclusions
   before approving a partial copy. A failed check leaves the original in place.
5. After transfer sign in again, configure your provider and confirm your
   workspace mappings before sending anything. Review drafts separately.
   The preview never sends them on import.

Keep the preview app you imported with until the return is complete. The
preview must use the exact Apple Silicon Bamboo **input** selected by
the installed Bodhi release. A matching version label alone is insufficient.
A pending component switch, a different binary or unrecognized profile stops
the transfer. Finish any approved update in the owning client first.

#### What is carried over

The transfer scans ordinary stopped Session v2 trees. A tree includes the
Root and all children in `sessions/<root>/children`. It retains the current
transcript and its validated JSONL reference, runtime and metadata sidecars,
ordinary actor records, final inbox receipts and watermarks, and regular files
in each Session's `attachments` directory, including older and unreferenced
files. It also carries supported schema-3
`projects/<id>/project.json` manifests, including same-Mac workspace paths.
Bamboo rebuilds the project and session indexes. The workspace files themselves
stay in their existing folders.

For Bamboo 2026.12.41 and 2026.12.42 the preview checks each `side-chat.json`
on import and return. These are the only reviewed versions of this unversioned
record format. If a side file is present, any other engine version blocks
the transfer. Both directions still require the exact same engine input and
component pair. The preview copies a stopped side chat only with its ordinary
Root. The Root birth token, conversation revision, Main history-clear marker
and project must match. Each quote must still point to a unique visible
user or assistant message. The file preserves the selected text, answers,
turn IDs, retry receipts and provider/model reference. Reopening it does not
replay a model request. Configure the original model separately before
asking a follow-up. Unsent side questions belong to the client and need
separate handling.

Check the excluded count even if all main sessions can be copied. A stale
generation, missing quote source, nonempty legacy context, child side chat
or excluded Root leaves the **entire** affected side chat in the original.
An active side writer blocks the transfer. A record still marked running
also blocks transfer unless the host can verify that it belongs to an old
generation of an ordinary Root and no writer holds a lease. In that case
the stale record requires explicit exclusion. Unknown engine formats,
damaged records, oversized files and conflicting source metadata stop
the transfer. Never edit the source files to make inspection pass.

Legacy, specially managed or elevated sessions and managed projects stay in
the source. One unsupported member excludes that entire Root tree. An
unresolved inbox, active execution, pending confirmation, relevant recovery
journal or damaged input blocks the operation, including on excluded trees.

Account settings, authentication material, keychain items, browser data,
application preferences, local composer state, project resources, skills,
user-installed executables, schedules, jobs and Work queues stay outside
the portable history. Check them
in the original client. Messages, model context and attachments can themselves
contain private data. Treat the new copies as sensitive local files.

#### Return with the newest messages

1. Save new drafts and resolve outstanding actions. Wait for side chats to
   finish, including those in closed panels. If you stop a side chat, wait
   for cancellation to finish and retry the check before stopping the service.
   After shutdown, inspect the return. The host rechecks both profiles, the
   initial snapshot and the original active pair and files. If the original
   changed, return stops.
   Reserve space for **two copies** of the displayed history plus **one**
   copy of the displayed public components and space for indexes.
   Save excluded items separately before approving a partial return.
2. Confirm the return of the **latest** preview history. This creates a new,
   private `BodhiReturn` profile. Neither `~/.bamboo` nor the preview profile
   is replaced. The preview cannot start another writer after return.
3. Quit both clients. To use the returned profile, launch the installed
   Bodhi binary with its explicit data directory **each time**. For the
   standard installation, run the following in Terminal.

```sh
BAMBOO_DATA_DIR="$HOME/Library/Application Support/com.bamboo.desktop/BodhiReturn" \
  "/Applications/Bodhi AI.app/Contents/MacOS/bodhi"
```

The returned profile records the same minimum Bamboo version and starts
with the verified active Bamboo and Lotus releases. It contains the original
Apple Silicon executable, the manifest and exact Lotus distribution, and the
verified browser runtime with its current publisher receipt. Bodhi can
revalidate this pair offline on first launch. The normal version floor and
future update checks still apply. No download settings, update history,
browser profile or credentials move with the components. The original
component cache must remain complete until return. If a check fails, keep
both profiles and correct the original installation through Bodhi.
Logging in and configuring your
provider is a separate step. Launching Bodhi from Finder still selects the
original profile and cannot display messages added in the preview.

#### Recovery and verification

Each transfer builds a private staging tree and a read-only snapshot under
`.bodhi-kernel/handoff-v1/snapshot`. The adjacent `manifest.json` lists each
portable file's size and SHA-256. The receipt binds it to the engine and
profiles. The host verifies copied bytes before publishing the entire tree
in one exclusive rename. The only linked file is the empty desktop writer
lock. Holding it in either desktop excludes the other, including during
drain. Messages, attachments and configuration files never share inodes.
Use one local filesystem with hard-link and exclusive-rename support.

If interrupted, reopen the preview and check status first. An unpublished
`.handoff-…` directory is never used as a profile. If the destination is
absent, inspect again. If publication succeeded, open the completed profile
instead of starting a second transfer. Preserve incomplete staging and all
originals if the state is unclear. A changed original or damaged initial
snapshot blocks return. There is no automatic merge or overwrite.

An earlier preview may have omitted side chats during import. If the
original contains a side chat that the import receipt did not cover,
the new verifier stops return with `conflict`. Quit both clients and keep
the original, preview and snapshot intact. Save any new preview-only work
separately before using the original profile again. Do not delete the
side chat or replace a receipt to force a return. Older snapshots without
side chats in the original retain their existing comparison format.

##### Checking before shutdown

The v2 supervisor is `asset:/@bodhi/host`. NSH launches it in
`~/Library/Application Support/com.bamboo.desktop`. The host accepts no
caller-supplied paths. Use the actual installed preview location.

```sh
cd "$HOME/Library/Application Support/com.bamboo.desktop"
host="/Applications/Bamboo.app/Contents/Resources/nsh/assets/@bodhi/host"
"$host" handoff status
```

For an `imported` profile, use the exact `profileId` from status to run
`"$host" handoff check-return "$profileId"` **before stopping the preview**.
The host verifies the imported profile and release identity and probes
all its side chat leases, including runs without a transcript. Both status
and this check leave the original profile alone. The check reads no messages,
creates no files and leaves the service running. A held lease returns
`busy` (exit 75). Keep the service running on any error or unknown response.
Only `{"v":1,"state":"idle","profileId":"<same ID>"}` indicates an idle
check. This is a snapshot. A new turn can start after the check, and a
released lease cannot prove the final answer was saved.

##### Offline supervisor commands

**After quitting both clients**, run `"$host" handoff inspect` only for
an empty destination. A manual commit uses
`"$host" handoff import "$token" drafts-saved`
with the exact token from that inspection, after saving drafts and checking
pending sends. For an imported profile use `inspect-return` and `return`
instead. When any side records exist, the v1 preview includes both
`sideChats` and `excludedSideChats`. Each counts whole conversations,
including at most one side file per session. The copied side files count
toward `bytes`. Omission of both fields preserves the original response
for profiles with no side records. Append `accept-partial` only when the
preview reports exclusions and you have separately confirmed them.
A token expires after ten minutes
and is scoped to the direction, identities, verified components and inspected
content. The preview reports `bytes` for one history copy and `componentBytes`
for the separate component copy. The latter is zero on import and positive
on return. Allow extra space for filesystem metadata and database rebuilds.

After confirmation, a new client starts the engine with `serve new` or
`serve <profileId>`. Creation is exclusive and an existing profile must
match the ID reported by status. The original `serve` remains available
for older clients. Starting an engine never copies a profile.

Every supported handoff command prints one version-1 JSON record and exits.
A busy profile returns exit 75. Other denied operations return exit 65 and
a reason from `version`, `pending`, `conflict`, `unsafe`, `unsupported` and
`io`. Reinspect after any failure. Older supervisors reject these commands
with exit 64 and no record. Do not interpret an unknown response as an empty
profile.

### Profile and controls

The supervisor pins sibling executables and reserves 127.0.0.1 port 49562.
Bamboo creates the fixed APFS volume and owns writer admission and shutdown.
The browser has a dedicated profile and a private debugging pipe. No debugging
port is opened. Shared tabs use one account and clean chats use transient browser
contexts. A shared login can affect all chats using the account. The application
never reads a system browser's profile or imports cookies from a keychain.

The first browser launch needs the signed-in user’s unlocked default keychain.
The supervisor stores a separate random 32-byte credential for this installation
under `Bamboo Browser`. The desktop data directory keeps the account UUID.
Only the managed browser process can request that credential through the private
`vault.sock` connection. Chromium uses a separate login keychain in its APFS
home. No default keychain or search list is changed. If the credential is
missing or inaccessible, keep the profile and restore keychain access. Deleting
the account ID or switching ad hoc builds may make that profile inaccessible.

The NSH client edits the focused page directly. The host reports the active
caret in viewport CSS pixels for positioning the macOS input method. Marked
text stays in the native editor until commit. Command-C on an HTTP(S) page
requests the active selection through the authenticated local helper, including
in clean sessions. The request is bound to the session, tab, revision and URL.
Password controls and selections over 16 KiB are refused. Command-V inserts
plain text through the ordered input channel. The host never reads the system
clipboard. Cross-origin frame contents are outside the selection bridge.

On a shared HTTPS page or a loopback test fixture, use Browser tools to choose
a host-only cookie JSON export or review a trusted unpacked Manifest V3 folder.
The native helper shows the host, grants and confirmation. It rechecks the active
session, tab, page revision and URL through a private local socket. Cancelling
leaves the profile alone. The helper never returns cookie bytes to Lotus. Reload
the page after import. Close all browser sessions and reopen the browser to
apply changes to extensions. Cross-site exports, clean conversations, remote
connections and extensions with broad permissions are rejected.

The host supports bounded downloads from verified direct HTTP(S) links.
Unverified script-created downloads are declined. Page evaluation requires the
engine's dedicated root authorization, a matching URL and a current document.
If process exit cannot be confirmed, preserve the original profile for recovery.
Do not clear launch markers manually.

### Validation

Run these from `native-macos` with `APP` pointing to the assembled application. The full browser test creates a temporary APFS
image, serves a loopback fixture and verifies rejection paths, tab identity,
input, dialogs, clean isolation, persistent cookies across an APFS remount,
extension loading and removal across restarts,
and the physical close receipt. It never selects files in a personal profile.

The live handoff test needs a pair-enabled preview, its exact public engine
input and a dedicated public-only `COMPONENTS` fixture directory. Include
`components-v1.json` with the active release pair, null queued and trial
values and empty history, the matching `lotus-npm-<sha256>/dist` and
`browser-<sha256>` slots, and the separate published receipt if reusing an
earlier runtime. For `test_handoff_live.py` the directory argument is optional
when the engine is already in the fixture under `bamboo-<sha256>/bamboo`.
Run the side-chat test once per reviewed Bamboo version. Set `ENGINE_VERSION`
to `2026.12.41` or `2026.12.42` and supply that version's executable, public
fixture directory, reviewed pair digest and exact public engine checksum.
Omitting the version flag keeps the original `2026.12.41` expectation.
The test compiles just the preview supervisor and runs three disposable
profiles against a loopback model. It checks the engine version, quoted
follow-ups, retry safety and residual history after a clear.
Never point either test at a user profile.

```sh
python3 -B -m unittest test_assembly.InputTests test_desktop test_handoff test_side_handoff
python3 -B test_side_handoff_live.py "$ENGINE" --components "$COMPONENTS" \
  --engine-version "$ENGINE_VERSION" --engine-sha256 "$EXPECTED_ENGINE_SHA256" \
  --handoff-pair-sha256 "$PAIR"
python3 -B test_handoff_live.py "$APP" "$ENGINE" --components "$COMPONENTS"
python3 -B browser-tools/tests/test_browser_tools.py
swiftc -warnings-as-errors -typecheck browser-host/*.swift browser-tools/ExtensionStore.swift browser-tools/Policy.swift
python3 -B test_managed.py "$APP"
python3 -B test_browser_host.py "$APP/Contents/Resources/nsh/assets/@bodhi/browser-host" \
  "$APP/Contents/Frameworks/Chromium.app/Contents/MacOS/Chromium"
```

### Release candidate assembly

The developer preview has no default update endpoint. For an accepted release,
build the client with a fixed HTTPS `--update-url` ending in `/latest.json`
and the matching NSH `--update-public-key`. Keep the private key offline.
Use a dedicated key for this product and increase the three-part version for
every upgrade. NSH compares versions, so a build-number change alone will
not offer an upgrade.

`desktop.py --release` additionally needs the original `--engine-manifest`
matching the repository's sidecar lock, the full Developer ID Application
`--identity`, a configured `--notary-profile`, an owner-only NSH `--key` and
an immutable HTTPS `--base-url` for the archive. The old locked engine lacks
the native handshake. A new accepted upstream release and lock are needed
before enabling this path. The assembler signs nested code first, notarizes
and staples the final application, checks Gatekeeper and signs the manifest
against the complete archive. Preserve the supplied app, archive, checksum,
`latest.json` and `latest.json.sig` together. The intermediate NSH package
does not contain the managed engine.

Assembly does not publish. The [release policy](#publish-bodhi-independently) still
governs frozen source, asset retention, admission and publication. The current
five-target Bodhi release controller and existing update channel are unchanged.
Before production, verify the picker and Keychain prompts on an unlocked Mac,
test the actual download and restart on an installed signed copy, and verify
the served manifest, signature and immutable archive from the released channel.
