# Component release preparation

Bamboo publishes native executables and browser assets through GitHub Releases. Lotus Next publishes its frontend through the public `@bigduu/lotus-next` npm package. Bodhi can verify either release independently of installer packaging.

## Independent component preflight

Run from this repository with Node, Python and authenticated GitHub CLI access.

```sh
node scripts/prepare-component-candidate.cjs --component bamboo latest --from 2026.11.42
node scripts/prepare-component-candidate.cjs --component lotus 2026.11.29
```

Omit the version or use `latest` to discover Bamboo's stable GitHub Release or Lotus Next's npm `latest` dist-tag. Preflight resolves that reference to an exact version and verifies the original artifacts and the release source in protected Dev history. If discovery or verification fails, the run fails. Pass an exact published version to check another release. Pass `--from <previous-version>` to include commit history between two exact published revisions of that component.

The JSON has kind `bodhi-single-component-candidate/v1` and contains `component`, `release`, `changes` and `changeHistory`. `changeHistory` preserves every commit identity and subject with the full comparison link. For long histories, `changes` retains recent entries and links to the complete comparison.

Bamboo verification checks the executable manifest, five platform digests, and Browser Host archive identity. When present, it also matches the browser companion manifest to the exact executable manifest and runtime archive digests at the same tag. The Bamboo result includes `missingBrowserRuntime`, which lists platforms without the companion runtime. Lotus Next verification checks the official npm tarball and its static manifest.

The **Prepare published components** workflow runs this preflight from Main.
Choose `bamboo` or `lotus`, optionally enter that component's exact version and
previous version, and leave the peer fields blank. The workflow uploads
`component-candidate.json` for review.

The workflow checks both producers hourly and on demand in `discover` mode.
For Lotus, discovery compares the standalone npm `latest` with exact
`chat-cutover-<version>` tags (dots replaced by hyphens). It verifies the
highest numeric candidate against the official package and its accepted source.
A paused recommendation stays paused. The standalone `--component lotus latest`
command still reads only `latest`. A paired tag never authorizes installation.
Each job reads its component's fixed client catalog and verifies that the bytes
match the protected branch revision. It compares the upstream stable release
with the catalog's explicit recommendation. A newer release produces a
candidate with the exact baseline catalog revision, SHA-256, branch commit, and
prior version. An unchanged recommendation produces a summary. The peer job
continues after a producer or catalog failure. Use `catalog` mode and enter one
exact version to verify a specific release against that same baseline.

Before uploading a candidate from either mode, the workflow starts the
published Linux x64 Bamboo executable with the exact published Lotus Next
assets in a temporary profile. The pair uses the candidate and the peer
recommendation from the same catalog snapshot. The probe verifies the owned
listener's version, the Lotus entry, Bootstrap API, realtime and authentication
requirements, and normal shutdown. It uploads `component-compatibility.json`
with the candidate SHA-256, tested artifact identities, catalog digests, and
workflow run and attempt. The workflow uses read permissions and consumes
published artifacts directly.

Discovery also prepares an exact replacement `bamboo-v1.json` or `lotus-v1.json`
in the evidence artifact for a forward recommendation. Paused and held versions
remain manual decisions. With Actions PR creation enabled and repository
variable `BODHI_AUTO_CATALOG_PRS=true`, a separate Main job checks both baselines
again, matches the receipt to the current attempt and opens one draft against
`components-stable`. If one producer check fails, its failure stays visible
and only the other producer's successful job from the same run, attempt and
Main revision may supply a proposal. Cancelled runs cannot open a draft.
An existing review takes precedence. When both components
advance, review Bamboo first and let the next run test Lotus with the new peer.
Closing an automated proposal leaves it closed for that same snapshot and version.
The workflow never merges a catalog.

## Maintaining the legacy and fallback catalogs

The protected `components-stable` branch serves one static file per component.
Older clients and explicit GitHub sources use these URLs.

- [bamboo-v1.json](https://raw.githubusercontent.com/bigduu/Bodhi-AI/components-stable/bamboo-v1.json)
- [lotus-v1.json](https://raw.githubusercontent.com/bigduu/Bodhi-AI/components-stable/lotus-v1.json)

Each file contains `schemaVersion: 1`, a positive `revision`, a
`recommendedVersion`, and `releases`. Each entry has the preflight's exact
`release` identity and `changes`. Keep each file within 1 MiB with at most
64 entries in ascending numeric version order. Increment its revision for every change.
`recommendedVersion` selects one listed version, or `null` to pause new offers.
Keep superseded releases listed while their downloaded updates should remain
eligible. Remove an entry to withdraw that version, updating the recommendation
in the same change if needed. A verified downloaded version remains eligible
when it is listed and still applicable to the active pair.
For an artifact-wide withdrawal, review the paired `channel-v1.json` bootstrap
entries in the same PR so fresh and older installations use safe artifacts too.

Before recommending a candidate, verify its original release evidence. The
`components-stable` PR must link the successful trusted workflow run and its
uploaded compatibility receipt. Verify the receipt's candidate SHA-256 matches
the reviewed candidate JSON and the peer catalog SHA-256 and recommended
artifact identity still match the current peer. If the peer changed, rerun the
probe against the new pair before merging.
Prepare and check the replacement file from the Bodhi source checkout.

```sh
node scripts/prepare-component-candidate.cjs --recommend-catalog bamboo component-candidate.json > bamboo-v1.json
node scripts/prepare-component-candidate.cjs --validate-catalog bamboo bamboo-v1.json
```

The preparation command rejects a stale component baseline and changes to a
retained release identity. It accepts an intervening peer catalog update when
the component's baseline bytes still match. Recheck compatibility if the
recommended peer changed. To prepare a withdrawal, run
`--withdraw-catalog bamboo VERSION [RECOMMENDATION|none]` in place of
`--recommend-catalog bamboo component-candidate.json`. Provide a replacement
recommendation or `none` when withdrawing the currently recommended version.
After merging, check the exact client URL against both the protected branch
and the reviewed file. Retry the read after CDN propagation if those bytes differ.

```sh
node scripts/prepare-component-candidate.cjs --verify-catalog bamboo bamboo-v1.json
```

Run the equivalent commands with `lotus` and `lotus-v1.json` for Lotus Next.
Publish the first two files before shipping a shell or activating the scheduled
workflow that reads them. Seed revision 1 from the reviewed bootstrap pair in
[catalog PR #396](https://github.com/bigduu/Bodhi-AI/pull/396).

```sh
seed_dir=$(mktemp -d)
curl -fsSL https://raw.githubusercontent.com/bigduu/Bodhi-AI/de5fe271a39fd30adeef6dce37d9cdbf82e50c10/channel-v1.json -o "$seed_dir/channel-v1.json"
echo "3015fd6c2549ee5b44cc6f85987752b28a00efbf2af703f1cc27443b334c6e60  $seed_dir/channel-v1.json" | shasum -a 256 -c -
node scripts/prepare-component-candidate.cjs --seed-catalog bamboo "$seed_dir/channel-v1.json" 9 > "$seed_dir/bamboo-v1.json"
node scripts/prepare-component-candidate.cjs --seed-catalog lotus "$seed_dir/channel-v1.json" 9 > "$seed_dir/lotus-v1.json"
```

## Stable catalogs on npm

The `@bigduu/bodhi-stable-catalog` package carries the original reviewed
`channel-v1.json`, `bamboo-v1.json`, and `lotus-v1.json` from the protected
`components-stable` branch. Each npm version is tied to one exact source
revision and keeps the catalog revisions and digests intact. The `latest` tag
selects the current mirror snapshot. Fresh installs still use the reviewed bootstrap pair. Older shells and
launchers without a runtime manifest continue to need the reviewed catalog.

Once the publisher is admitted to Dev and the controller reaches Main,
**Reconcile the reviewed npm catalog** checks every 15 minutes. It requests
publication from protected Dev only for a newer protected catalog PR merge.
The publisher rejects an advanced head. A running publication is left alone.
Inspect the original run and retained archive before recovering a failed upload.
Set the repository variable `BODHI_PAUSE_NPM_CATALOG=true` to suspend automatic requests.
An active manual publication pauses reconciliation. For manual runs without
a source input that finished since the merge, the controller checks the
retained receipts from every attempt against the GitHub artifact digests.
Missing evidence or a failed publication of the same source requires
inspection of the original run before another upload.

For manual verification or initial enrollment, dispatch **Prepare published components**
from protected `dev` with `component=npm-catalog`. Use `npm_operation=verify` to assemble the snapshot and
check its members. For the first live version, configure the
`BODHI_NPM_STAGE_TOKEN` Actions secret with an npm stage-only token authorized
for `@bigduu`, run `stage`, and approve the retained package in npm's staged
packages list. Set Trusted Publishing on the package for `bigduu/Bodhi-AI` and
workflow `prepare-components.yml`. Use `publish` for later snapshots. The
workflow checks the current protected catalog revision again before upload
and verifies the exact registry version and integrity.

## Catalog publication for older shells and initial bootstrap

The workflow defaults to `pair` for the existing catalog. Enter both exact published versions. If change history is needed, enter both previous versions too. The equivalent local command produces a `bodhi-component-candidate/v1` artifact.

```sh
node scripts/prepare-component-candidate.cjs 2026.11.39 2026.11.26 > component-candidate.json
```

Use `--from <previous-bamboo> <previous-lotus>` to collect the producers' commit descriptions between exact published revisions. The previous paired candidate JSON is also accepted as a local input. Verify compatibility before publishing a pair.

The catalog lives at `channel-v1.json` on the protected `components-stable` branch. Its fields are `schemaVersion: 1`, `shellProtocol: 1` and `combinations`. Copy the verified candidate's `combination` and add the next `sequence`, a `bootstrap` flag for fresh installations and the compatible predecessors in `accepts`. Each predecessor is a pair of `bambooManifestSha256` and `lotusManifestSha256` values. The first pair uses sequence 1, `bootstrap: true` and an empty `accepts`.

Maintain the legacy catalog for older shells and the initial pair for a fresh
installation. Verify each new bootstrap pair before marking it eligible.

## Applying an update in Bodhi

Open **Download settings** on the startup screen or in **Help → Versions and
Updates**. **Automatic (prefer official)** is the default for profiles without
a saved source or a legacy mirror. Saved choices and the proxy are preserved.
Select **GitHub** or **npm Registry** with the mirror field empty to avoid
contacting the built-in mirrors.

Automatic mode reads version information from the official npm registry and
can use the official GitHub records when npm is unavailable. Before transferring
Bamboo, its browser runtime or Lotus, Bodhi requests the first 8 KiB of the
same archive from npm, Tencent Cloud and Alibaba Cloud (npmmirror) in parallel. Each round
has a 1.25 second limit. A mirror needs two consistent wins by at least 80 ms
and 25% over npm, or two unavailable npm samples. Close mirror results,
inconsistent measurements and missing evidence favor npm. Unavailable or
stalled transfers can switch sources. Only files matching the approved size
and SHA-256 are accepted. The selected transport is shown for each download.

Select **Alibaba Cloud (npmmirror)** to download npm archives from
`https://registry.npmmirror.com` without speed tests. Bodhi still obtains
version metadata from the official registry and verifies the archive against
the approved digest. If the mirror lacks an archive, Bodhi tries the same
version from npm. Switching sources preserves your custom npm URL and proxy.

Select **npm Registry** in **Download settings** to use an optional HTTPS npm
mirror, including a registry under a path such as `https://example.org/npm/`.
Use **Use official registry** and save to clear the override. The official
registry supplies the version and SHA-512 for producer discovery. The mirror
transports the catalog archive, Bamboo launcher and platform packages, browser
runtime and Lotus tarball. A custom file mirror and a proxy are separate settings.
Never put credentials, query parameters or fragments in the registry URL.

For installed profiles, automatic and manual checks in Automatic and npm modes
resolve each producer independently. Bamboo follows `@bigduu/bamboo-agent@latest`.
The launcher must carry the original `bamboo-sidecars-v3.json` and
`bamboo-desktop-browser-runtimes-v1.json` alongside the npm transport index.
Bodhi checks all five targets and their receipts. A launcher missing the
runtime manifest uses the reviewed Bamboo catalog. A malformed runtime
manifest fails verification.

Lotus follows `@bigduu/lotus-next@latest`. If the active version is already
ahead of latest and has its exact `chat-cutover-Y-M-N` tag, Bodhi selects
the highest numeric release whose tag matches its value on that track.
It ignores unrelated tags and prereleases. The verified resource inventory
is reused in memory only when both version and official integrity match.
These paths require no catalog PR for each new self-contained release.
Catalog withdrawal alone does not withdraw a direct npm release. Move the
producer tag and deprecate a withdrawn npm version as well.

Each offer retains the current build of the other component. A failed check
for one producer leaves the other usable. The shell records exact identities
across both sources and preserves the last reviewed catalog revision.
Explicit GitHub and custom file sources continue to use the reviewed catalogs.

Bodhi checks for component updates automatically every three hours by default.
In **Versions and Updates**, set the automatic interval in hours. Set it to
zero to check only when you choose **Check for updates**. Bodhi keeps the last
attempt time across restarts and retains verified downloads in either mode.

Bodhi groups new component versions into one reminder per profile. Versions
already announced or shown by a manual check stay quiet across restarts,
including when only the other component changes. Closing a reminder leaves
the update available in **Versions and Updates**. Skipped and verified
downloads do not trigger reminders. These records are separate from the
component journal so earlier shells can still read the profile.

Enable **Update Lotus in the background** to download the recommended Lotus
release at scheduled checks. This setting starts off and requires a nonzero
interval. A verified download waits until the workspace is hidden or minimized
and the updates window is closed. Bodhi checks the current recommendation
again online and defers refresh if it detects unfinished input. Skipped versions,
paused offers and a different staged download take precedence. Automatic Lotus
updates never request a restart or change the Bamboo kernel.

In **Versions and Updates**, each component panel shows its running version, the
eligible published version, release notes when supplied, and update controls. A verified
download is still available after Bodhi recommends a newer release while the
downloaded version remains listed and compatible with the running pair.
The profile minimum Bamboo version applies at startup and during updates.

When an individual offer has no notes, expanding **Release notes (npm / GitHub)**
checks the npm catalog for that exact release in npm and Automatic modes.
If there is no match, Bodhi requests a public GitHub comparison of the installed
and target source revisions without a token. It shows up to 20 recent non-merge
commit subjects and a link you can copy for the full comparison. Collapse and
reopen to retry after a network failure. Background checks, downloads and
activation never wait for this lookup. See the [component panel example](demos/component-release-notes.png).

Choose **Download update** for the selected target. Bodhi downloads its changed
assets and verifies the cached peer. Large downloads use up to four concurrent
HTTP ranges and write them in order so they can resume after an interruption.
Sources that cannot serve ranges use a single stream. Bodhi checks the final
size and SHA-256 before staging. It starts the exact pair in an isolated
profile and checks Bamboo's live Bootstrap capabilities against the Lotus
frontend requirements. One verified selection can be staged at a
time. The shell rechecks the listed stable release identity before shutdown and
the replacement's Bootstrap before recording activation. The active verified
components can start offline. Choose **Refresh and update Lotus** for a Lotus-only
update. Bodhi checks for visible unfinished input, swaps the private serving
directory, verifies the new entrypoint and Bootstrap on the original listener
and refreshes the workspace at the same route. Bodhi and Bamboo keep running.
If verification or navigation fails, Bodhi restores the previous files.
Choose **Update Bamboo** for Bamboo-only updates
or **Restart and update** for paired component updates after long-running work
finishes. Bodhi requests Bamboo's normal shutdown, waits for the owned process
to release the profile lease and port, then verifies the effective versions.

When Bamboo publishes a standalone browser receipt, Bodhi checks its catalog
SHA-256 and compares its file inventory with local browser installations.
Matching files are verified and reused across Bamboo versions. Bodhi saves the
verified receipt for offline startup. If the receipt is unavailable or no
cache verifies, Bodhi downloads and verifies the full browser archive.

For a one-click kernel switch, choose **Update and restart now** for a downloaded,
verified target that is still eligible. A Bamboo process with immediate
checkpoint support can discard an in-progress model response and flush the
session's completed history. Bodhi verifies the durable handoff before
terminating that process. After restarting, Bamboo resumes eligible sessions
under their original IDs. Bamboo may still wait for an active tool to reach a
durable boundary. A failure to confirm the handoff keeps the current version
selected.

Older Bamboo versions offer **Force update and restart**. This action
terminates the managed process and running tasks need to be started again. Both
paths confirm that the old process released the profile writer lease and port
before switching to the exact selected versions.

If the catalog check is unreachable or times out, Bodhi can recheck the exact
cached bytes of a previously verified selection. A returned withdrawal or
release identity change blocks the update.

If an approved update is queued and shutdown takes longer than the wait, use
**Retry restart** after shutdown finishes, or reopen Bodhi to apply the queued
update. Unix kernels without the managed shutdown channel use Bamboo's SIGTERM
shutdown. Automatic restart on Windows requires a kernel that supports the
managed shutdown channel.

## Updating Bamboo in the same Bodhi window

A Bamboo-only update keeps the Bodhi process and its windows. Bodhi prepares
the files and checks the replacement before opening its built-in transition
page. It hands off sessions through the managed local control channel when
available, waits for the old process to release the writer and port, and
starts the exact verified Bamboo at the same loopback origin. During the
switch it uses the local component cache.

After verifying the new process and Lotus resources, Bodhi reconnects the
main window to its previous workspace route and resumes eligible saved sessions.
The update window distinguishes shutdown, startup, reconnecting and session
recovery. If a handoff fails after shutdown has begun, open **Versions and
Updates** and use **Retry Bamboo update**. If the old process exits without
confirming the handoff, Bodhi can restore the verified original release before
a replacement trial begins. A profile already opened by a newer Bamboo keeps
its minimum-version guard. Session recovery requires a valid checkpoint.

Lotus reloads its document when the workspace returns. Recovery for an unsent
composer draft is developed in [Lotus Next #737](https://github.com/bigduu/lotus-next/issues/737).

## GitHub credentials for the Bamboo endpoint test

In **Versions and Updates**, use **Test token** to check optional GitHub
credentials through the current proxy route. A fine-grained token with public
repository read access is sufficient. Bodhi sends it only to the official
Bamboo GitHub REST API during that test. Stable catalog reads and the configured
download sources use their own requests. A GitHub rate-limit response gives a
retry time. Changing or removing the token clears that cooldown.

Bodhi shows whether the token is stored in macOS Keychain or Windows Credential
Manager, or held only for the current session. Linux uses session storage in
the running Bodhi process. Use **Remove token** to return to anonymous checks.

## Importing a Bamboo update from local files

If the GitHub Release API is unavailable, download three files from the same [official Bamboo release](https://github.com/bigduu/Bamboo-agent/releases) into one folder:

- `bamboo-sidecars-v3.json`
- `bamboo-<target>` (add `.exe` on Windows)
- `bamboo-browser-runtime-v1-<target>.tar.gz`

On Apple Silicon, the target is `aarch64-apple-darwin`. In **Versions and Updates**, choose **Import local update…** in the Bamboo panel and select `bamboo-sidecars-v3.json`.

You can substitute `bamboo-browser-runtime-v1-<target>.receipt.json` from the
same release if Bodhi already has the matching browser files in its cache.

Bodhi reads the two small official release manifests over HTTPS, using the configured **Proxy URL** if present. This skips the GitHub REST API and reads the executable and browser runtime from the selected local folder. **Download source** controls automatic artifact downloads. It is independent of **Proxy URL** and does not route release metadata. Import verifies each local file against the official release and checks compatibility with the running Lotus Next. After verification, choose **Restart and update** when ready. A verified import can be applied without internet access.

## Rolling back Lotus Next

After a Lotus-only update becomes ready, Bodhi records the exact previous
Lotus and Bamboo combination. In the Lotus Next panel, choose **Restart and
roll back to {version}** after finishing running tasks. Bodhi verifies the
cached assets locally, stops its own Bamboo normally, and checks the profile
writer and service port before staging the rollback. It starts the same
Bamboo with the previous Lotus and verifies the served frontend. If the
rollback fails at startup, Bodhi reopens the active combination. If the
existing process is still shutting down, retry the same rollback once it
exits.

Bodhi hides the rolled-away Lotus build from new offers after a successful
rollback. Choose **Show the version I rolled back from** to make it eligible
again. Existing profiles gain this rollback option after their first verified
Lotus-only update with this shell. Changing Bamboo requires new compatibility
evidence for any previously used Lotus build.
