# Bodhi AI

[![Listed on Rustyard](https://rustyard.store/badge.svg)](https://rustyard.store/apps/bodhi-ai/)

[Download Bodhi](https://github.com/bigduu/Bodhi-AI/releases/latest) · [简体中文](README.zh-CN.md)

Bodhi is an open-source desktop agent for your projects. Pick a folder and a model, then ask it to read files, run commands, or make changes. Review its tool calls and approvals in the chat.

![Bodhi's English interface showing a file read and the test command it found.](docs/demos/first-task-en.gif)

Recorded in Bodhi 2026.11.39 on macOS with a local model and a sample project.

## Install

The release has installers for Apple Silicon Macs (macOS 13.5+), Windows x64 and ARM64, and Linux x64 and ARM64.

On Apple Silicon Macs or APT-based Linux x64, you can also install from the terminal.

```sh
curl -q --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL https://bigduu.github.io/Pavilion/install.sh | sh
```

Bodhi is also available through the [Homebrew tap](https://github.com/bigduu/homebrew-tap). Open **Download settings** during startup or in **Versions and Updates** to change the download source or proxy, then retry. See the [settings implementation](src-tauri/src/component_download/settings.rs) and [download tests](src-tauri/src/component_download/tests.rs) for URL validation, fallback and integrity checks.

## Run your first task

1. Open Bodhi and wait for the components to download.
2. Open **Settings → Provider**. Add a provider, enter its key, add a model, and save. Under **Default model preferences**, choose it for **Chat**, then select **Verify and use model** or **Save preferences**, as shown.
3. Open a conversation and pick a project folder. Try this with a project that documents its test command.

   > Read this project's README and tell me the command to run its tests. Leave the files unchanged.

Sessions are saved on your computer. The model provider and remote tools you set up may receive task data.

## Docs

[Updates and rollback](docs/component-releasing.md#applying-an-update-in-bodhi) · [Build from source](docs/development.md) · [Bamboo runtime](https://github.com/bigduu/Bamboo-agent) · [MIT](LICENSE)
