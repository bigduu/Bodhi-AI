# 菩提 Bodhi AI

[下载](https://github.com/bigduu/Bodhi-AI/releases/latest) · [跑第一个任务](#跑第一个任务) · [更新工作区](#更新工作区) · [源码开发](docs/development.zh-CN.md) · [English](README.md)

菩提是一款开源桌面应用。选好项目文件夹和模型，就能让 AI 助手读代码、改文件、跑命令。你可以在会话里展开每一步的工具记录，遇到审批请求时直接选择允许或拒绝。

![菩提展开文件读取记录，在示例项目的 README 中找到测试命令。](docs/demos/first-task-zh.gif)

这次菩提找到了示例项目的测试命令 `python3 -m unittest discover -s tests`，没有执行测试。录屏使用 Lotus Next 网页界面和模拟的 Bamboo 事件，未调用模型。

## 安装

[选择安装包](https://github.com/bigduu/Bodhi-AI/releases/latest)，支持 Apple Silicon Mac（macOS 13.5 及以上）、Windows（x64 或 ARM64）和 Linux（x64 或 ARM64）。

首次启动时，菩提会下载并启动 [Bamboo 引擎](https://github.com/bigduu/Bamboo-agent/blob/dev/README.zh-CN.md)，加载 [Lotus Next 界面](https://github.com/bigduu/lotus-next/blob/main/README.zh-CN.md)。两个组件都可以在菩提里管理。

<details>
<summary>终端安装、Homebrew 和下载设置</summary>

Apple Silicon Mac 和使用 APT 的 Linux x64 可以运行[安装脚本](https://bigduu.github.io/Pavilion/install.sh)。

```sh
curl -q --proto '=https' --proto-redir '=https' --tlsv1.2 -fsSL https://bigduu.github.io/Pavilion/install.sh | sh
```

Apple Silicon Mac 也可以通过 [Homebrew tap](https://github.com/bigduu/homebrew-tap) 安装。

如果组件下载卡住，在启动页或「帮助 → 版本与更新」打开「下载设置」，切换下载源或配置代理，保存后重试。[下载源和回退机制](docs/component-releasing.md#applying-an-update-in-bodhi) · [设置源码](src-tauri/src/component_download/settings.rs) · [下载测试](src-tauri/src/component_download/tests.rs)

</details>

## 跑第一个任务

1. 打开「设置 → 提供方」，添加提供方、密钥和模型，然后保存。
2. 在「默认模型偏好」里选好「对话」模型，按提示点击「验证并使用模型」或「保存偏好」。
3. 新建会话，选择一个在 README 里写明测试命令的项目文件夹，试着发送这句话。

> 读一下 README，找出运行测试的命令。先别执行，也不要改文件。

展开文件读取记录核对结果。如果选的是这个仓库，菩提构建脚本的测试命令是 `npm run test:build`。确认后可以让助手运行测试，解释失败的原因。

会话保存在本机。你配置的模型服务和远程工具可能收到任务涉及的文件内容和命令输出。

## 更新工作区

打开「帮助 → 版本与更新」，点击「检查更新」。如果 Lotus Next 有独立更新，先展开「变更说明」查看改动，再点「下载更新」。验证完成后选择「刷新并更新 Lotus」。工作区会刷新，菩提和 Bamboo 继续运行。

![检查并下载 Lotus Next 更新。刷新后，Lotus Next 版本变化，Bamboo 版本保持不变。](docs/demos/update-lotus-zh.gif)

*浏览器录制的菩提更新窗口。版本和下载进度使用模拟数据，未实际安装更新。*

[更新和回滚](docs/component-releasing.md#applying-an-update-in-bodhi) · [桌面开发](docs/development.zh-CN.md) · [项目总览](https://github.com/bigduu/Zenith/blob/main/README.zh-CN.md) · [MIT 许可证](LICENSE)

[![已收录于 Rustyard](https://rustyard.store/badge.svg)](https://rustyard.store/apps/bodhi-ai/)
