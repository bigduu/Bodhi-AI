# Native macOS development assembly

Build an isolated AppKit client from a local **managed** NSH input and the already published, pinned Bamboo engine. This path is separate from the production Tauri installer and updater. No release locks, existing profiles, application bundles or channels are changed.

## Build and exercise

Use macOS with Xcode Command Line Tools, Python 3, a local Lotus Next checkout containing `native/package-macos.py`, Rust and NSH 0.10.1. Build the input in the Lotus checkout with `python3 native/package-macos.py --managed /tmp/LotusManaged.app`. Only use a trusted local build. The ad hoc code signature checks local integrity and does not establish a publisher identity.

Place the unmodified manifest named by [the lock](../scripts/bamboo-sidecar-lock.json) and its raw macOS engine for the current architecture in the same directory. For the current Apple Silicon lock these are `bamboo-sidecars-v3.json` and `bamboo-aarch64-apple-darwin`. The assembler verifies the manifest digest, source revision, version, target, file size and engine SHA-256. Supply a fresh destination for each build.

```sh
python3 native-macos/assemble.py /tmp/LotusManaged.app /path/to/published-assets "/tmp/Bodhi Native.app"
BODHI_NATIVE_APP="/tmp/Bodhi Native.app" python3 native-macos/test_assembly.py -v
```

The integration tests launch the assembled GUI and engine under temporary homes, check bootstrap and force the test client to exit. Run them from a logged-in Mac with port 49562 available. Without the environment variable only input-validation tests run.

## Lifecycle and limits

The only supervisor command is `serve`. It verifies the adjacent executable on each launch and locks the dedicated profile in `~/Library/Application Support/com.bamboo.bodhi.native/Bamboo`. It starts Bamboo on loopback at port 49562 with a restricted environment and a private managed-shutdown directory. The engine must create its own ready marker before the host can signal the client. The client checks the matching version and health before attaching. An existing listener or locked profile causes a startup error. The supervisor requests cooperative shutdown on parent loss and bounds escalation to its own child. An abrupt client exit can take several seconds to drain.

Move a verified development copy into a separate location for testing. Quit before switching builds. Keep the earlier build and back up this dedicated profile before trying a newer engine. This path has no automatic profile migration, production updates, notarization or claim of production equivalence.

The pinned engine includes its published HTTP assets. The native client consumes its APIs and never loads those assets as a UI. The assembly supplies neither a Node runtime nor the Tauri browser plugin. Local browser sessions, extension management and cookie import require separate host support. The standalone client can display frames from a compatible server.
