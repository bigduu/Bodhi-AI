# Bodhi AI

[Download](https://github.com/bigduu/Bodhi-AI/releases/latest) · [First task](#run-your-first-task) · [Updates](#update-your-workspace) · [Build from source](docs/development.md) · [简体中文](README.zh-CN.md)

Bodhi is an open-source desktop app for working with an AI agent in a project folder. Choose your model, ask the agent to read or change files, and inspect the commands it runs. Review approval requests right in the conversation.

![Bodhi reads a project README and shows the test command along with the source file.](docs/demos/first-task-en.gif)

In this sample project, Bodhi finds `python3 -m unittest discover -s tests` without running it. Recorded in the Lotus Next web interface with simulated Bamboo events and no model call.

## Install

[Choose an installer](https://github.com/bigduu/Bodhi-AI/releases/latest) for macOS 13.5+ on Apple Silicon, Windows (x64 or ARM64), or Linux (x64 or ARM64).

On first launch, Bodhi downloads and starts the [Bamboo engine](https://github.com/bigduu/Bamboo-agent) and loads the [Lotus Next interface](https://github.com/bigduu/lotus-next). You can manage both components from the app.

<details>
<summary>Terminal installation, Homebrew and download settings</summary>

The [terminal installer](https://bigduu.github.io/Pavilion/install.sh) supports Apple Silicon Macs and APT-based Linux x64.

```sh
curl -q --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL https://bigduu.github.io/Pavilion/install.sh | sh
```

On Apple Silicon Macs you can also use the [Homebrew tap](https://github.com/bigduu/homebrew-tap).

If a component download stalls, open **Download settings** at startup or in **Help → Versions and Updates**. Change the source or proxy, save, and retry. [Source selection and fallback](docs/component-releasing.md#applying-an-update-in-bodhi) · [Settings implementation](src-tauri/src/component_download/settings.rs) · [Download tests](src-tauri/src/component_download/tests.rs)

</details>

## Run your first task

1. In **Settings → Provider**, add your provider, API key and model, then save.
2. In **Default model preferences**, choose the model for **Chat**. Select **Verify and use model** or **Save preferences**, as shown.
3. Start a chat and select a project whose README documents how to run tests. Try this request.

> Read the README and show me the test command. Don't run it or edit any files.

Expand the file read to check the result. If you've cloned this repository, the command for Bodhi's build scripts is `npm run test:build`. When you're ready, ask the agent to run it and explain any failures.

Sessions are stored on your computer. Your model provider and any remote tools you configure may receive file contents and command output.

## Update your workspace

Open **Help → Versions and Updates** and select **Check for updates**. If a separate Lotus Next update is available, expand **Release notes** to see what changed, then choose **Download update**. Once verified, select **Refresh and update Lotus**. The workspace refreshes while Bodhi and Bamboo keep running.

![Bodhi checks for updates and shows the new Lotus Next version while the Bamboo version stays the same.](docs/demos/update-lotus-en.gif)

*Bodhi's update window recorded in a browser with simulated download and version data. No update was installed.*

[Updates and rollback](docs/component-releasing.md#applying-an-update-in-bodhi) · [Desktop development](docs/development.md) · [Project overview](https://github.com/bigduu/Zenith) · [MIT license](LICENSE)

[![Listed on Rustyard](https://rustyard.store/badge.svg)](https://rustyard.store/apps/bodhi-ai/)
