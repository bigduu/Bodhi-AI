# Split CEF runtime on Apple Silicon

The macOS arm64 desktop runs Lotus in the system web view and uses one CEF implementation for all managed browser tabs. Bamboo owns the session and the tab. The user's AppKit view and Agent commands address the same page. Node and Playwright remain necessary for the control channel. A CEF build requires a matching Bamboo executable and Host. Other targets keep their existing packages.

## Build and distribute

1. Build the complete desktop as described in [the native browser guide](../src-tauri/cef/README.md). A full CEF bundle requires `BAMBOO_SIDECAR_SOURCE=local` until a compatible Bamboo release is pinned. For a thin shell, set `BODHI_CEF_SPLIT=1`, request only the app bundle and stage the matching local Bamboo Host or pin the compatible release before invoking the Tauri wrapper. It stages Node and Playwright for the signed assembly and omits chrome-headless-shell. The ordinary thin DMG workflow remains separate. Its payload verifier continues to reject embedded components. The Playwright lock still describes the browsers supported by the library.
2. When signing an update, optionally set BODHI_CEF_PREVIOUS_APP to a trusted previous app. The signing hook will reuse a prior arm64 signature only if the freshly built executable and the old one both verify and have identical full SHA-256 CodeDirectory hashes and team identifiers. Otherwise a timestamp change can cause a new component hash.
3. Sign the complete app inside out, notarize and staple with the release identity. Keep the signed original. Run the publisher below on the same complete app without modifying it. The publisher handles ordinary files only, checks the signature and rejects links and Headless Chromium. The four archives contain CEF plus helpers and notices, Node, Playwright and its package locks, and the changing shell with the Host and receipts.
4. Build a bootstrap executable with the manifest digest printed by the publisher and the Apple team ID pinned at compile time. Sign and notarize the installer independently. Ship the small installer and matching manifest over the trusted desktop distribution channel. Publish immutable archives at the chosen HTTPS origin or on a company mirror. These steps are independent of the current release jobs.

```sh
python3 scripts/pack-cef-runtime.py "$SIGNED_APP" "$FEED"
export BODHI_CEF_MANIFEST_SHA256="$MANIFEST_DIGEST"
export BODHI_CEF_TEAM_ID="$TEAM_ID"
export TAURI_CONFIG="$(cat src-tauri/tauri.thin.conf.json)"
unset BODHI_NATIVE_CEF BODHI_CEF_FIXTURE
cargo build --release --locked --features thin-shell,cef-installer --bin bodhi-runtime
```

## Install and roll back

Use a dedicated per-user directory with mode 0700 on APFS. The parent directory must already exist. Start the installer before launching Bodhi and close the running desktop before upgrades. The installer never re-signs or overwrites a running managed app. It validates the manifest, downloads only missing components, and holds a local lock. It accepts a different HTTPS mirror with the same pins. Optional legacy input points to an extracted browser-runtime directory. Only matching Node and Playwright files with matching permissions are imported. An older profile or browser image is never imported.

```sh
bodhi-runtime "$PRIVATE_DIR" "$MANIFEST" "$HTTPS_ORIGIN" "$LEGACY_RUNTIME"
bodhi-runtime "$PRIVATE_DIR" "$MANIFEST" --rollback
```

Rerun the same install after interruption. A partial archive is named by expected digest. Only a contiguous prefix is reusable. The response range, size and final hash are checked. A server ignoring Range requires a new full transfer. Repeated application launches do not run the installer. Cached components are verified before APFS cloning into a fresh sibling app. The installer verifies the merged inventory, full signature, expected identity and release Gatekeeper assessment before an atomic swap. A previous verified bundle is kept for an explicit rollback. An application rollback does not revert profile contents. Allow space for partial files, staging and previous versions. The installer does not delete old cache slots automatically.

## Local verification

Use two ad hoc signed fixture apps with distinct CFBundleVersion values and the staged CEF-only browser-runtime under Contents/Resources. Re-sign the complete fixtures on the publisher side after staging. Run the packer on both with the same feed. Build the installer as above without --release. Only debug builds accept a numeric loopback HTTP test origin and a supplied test digest.

```sh
python3 -B src-tauri/cef/experiment/interrupt.py "$INSTALLER" "$FEED" "$PIN_A" "$PIN_B" "$LEGACY_RUNTIME"
BODHI_CEF_TEST_APP="$FIXTURE_APP" PROBE_BAMBOO="$BAMBOO" node scripts/browser-bundle-smoke.cjs aarch64-apple-darwin
```

The interruption test kills its own installer mid-download, verifies the next Range start, upgrades, takes the server offline, reopens the cache, rolls back and rejects an incorrect pin. The desktop test uses synthetic data and a mock keychain. Its native save path is confined to the test directory. The test does not validate the system save panel, real account credentials or Developer ID notarization.
