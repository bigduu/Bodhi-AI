# Trying Bamboo for Mac with a Bodhi profile

The AppKit preview can start empty or take an independent copy of supported
history from **the default Bodhi profile on this Mac**. The older desktop and
its updater keep their normal defaults. There is no background migration or
synchronization. Keep both apps, the original profile and a separate backup.

## Before starting the preview

1. Finish pending sends, questions, approvals, delegated work and scheduled
   runs in Bodhi. Save unsent text and attachments separately. The engine
   cannot see WebView drafts or pending input stored by the interface.
2. Quit the desktop clients and any standalone Bamboo process. Let shutdown
   finish. Never remove a lock, retry a pending send, or force a stopped
   state to make inspection pass.
3. At first launch choose **New profile** for an independent empty account,
   or **Inspect** before starting the engine. Inspection reads `~/.bamboo`.
   If you use a custom `BAMBOO_DATA_DIR`, keep using Bodhi with that directory.
   Choosing New reserves the preview profile and prevents a later import into it.
4. Check the engine version and counts for projects, sessions and attachments.
   The session count includes children. Allow space for **two copies** of
   the displayed bytes plus working space for new indexes. Review exclusions
   before approving a partial copy. A failed check leaves the original in place.
5. After transfer sign in again, configure your provider and confirm your
   workspace mappings before sending anything. Review drafts separately.
   The preview never sends them on import.

Keep the preview app you imported with until the return is complete. The
preview must use the exact Apple Silicon Bamboo **input** selected by
the installed Bodhi release. A matching version label alone is insufficient.
A pending component switch, a different binary or unrecognized profile stops
the transfer. Finish any approved update in the owning client first.

## What is carried over

The transfer scans ordinary stopped Session v2 trees. A tree includes the
Root and all children in `sessions/<root>/children`. It retains the current
transcript and its validated JSONL reference, runtime and metadata sidecars,
ordinary actor records, final inbox receipts and watermarks, and regular files
in each Session's `attachments` directory. It also carries supported schema-3
`projects/<id>/project.json` manifests, including same-Mac workspace paths.
Bamboo rebuilds the project and session indexes. The workspace files themselves
stay in their existing folders.

Legacy, specially managed or elevated sessions and managed projects stay in
the source. One unsupported member excludes that entire Root tree. An
unresolved inbox, active execution, pending confirmation, relevant recovery
journal or damaged input blocks the operation, including on excluded trees.

Account settings, authentication material, keychain items, browser data,
application preferences, local composer state, project resources, skills,
executables, schedules, jobs and Work queues are outside the copy. Check them
in the original client. Messages, model context and attachments can themselves
contain private data. Treat the new copies as sensitive local files.

## Return with the newest messages

1. Save new drafts, resolve outstanding actions and stop the preview service.
   Inspect the return. The host rechecks both profiles, the initial snapshot
   and the original engine. If either side diverged or an item is excluded,
   keep the originals and export what you need before proceeding.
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

Bodhi uses its authenticated component catalog and may need network access to
prepare the new profile. The returned profile records the minimum Bamboo
version. Older components cannot open it. Logging in and configuring your
provider is a separate step. Launching Bodhi from Finder still selects the
original profile and cannot display messages added in the preview.

## Recovery and verification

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

### Offline supervisor commands

The v2 supervisor is `asset:/@bodhi/host`. NSH launches it in
`~/Library/Application Support/com.bamboo.desktop`. The host accepts no
caller-supplied paths. To inspect manually **after quitting both clients**,
use the following commands with the actual installed preview location.

```sh
cd "$HOME/Library/Application Support/com.bamboo.desktop"
host="/Applications/Bamboo.app/Contents/Resources/nsh/assets/@bodhi/host"
"$host" handoff status
"$host" handoff inspect
```

The first command never opens the original profile. Only inspect an empty
destination. A manual commit uses `"$host" handoff import "$token" drafts-saved`
with the exact token from that inspection, after saving drafts and checking
pending sends. For an imported profile use `inspect-return` and `return`
instead. Append `accept-partial` only when the preview reports exclusions
and you have separately confirmed them. A token expires after ten minutes
and is scoped to the direction, identities, engine and inspected content.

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
