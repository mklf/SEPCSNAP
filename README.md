# SpecSnap 3GPP 下载器

基于 Tauri 的桌面工具，用于从 3GPP 官方 FTP 站点递归遍历目录并批量下载指定文件，支持并发访问、实时进度与本地目录选择。前端采用 Tailwind CSS 与 Font Awesome 构建。

## ✨ 核心特性

- **递归遍历**：从任意起始目录 URL 出发，智能识别子目录与文件列表。
- **并发加速**：支持自定义线程数（1-32），提升目录扫描与下载效率。
- **实时进度**：可视化展示访问页面数、待处理/进行中任务以及单个文件的状态。
- **本地保存**：保留 FTP 目录层级，将目标文件写入本地自定义目录。

## 🚀 快速开始

```bash
pnpm install
pnpm tauri dev
```

首次运行会安装所需依赖。开发模式下会打开桌面窗口，可实时体验 UI 与功能。

## 🛠️ 使用方式

1. 输入或粘贴 3GPP FTP 上的起始目录 URL（例如 `https://www.3gpp.org/ftp/Information/`）。
2. 在目标文件列表中，每行填写一个期望下载的文件名。
3. 选择本地保存目录，并根据网络环境调整并发线程数。
4. 点击「开始下载」，观察进度面板与活动日志。

遍历完成后，所有成功的文件会保存在指定目录内，保持与远端相同的层级结构；未找到的文件会在状态列表与日志中标记提示。

## 🧰 推荐开发环境

- [VS Code](https://code.visualstudio.com/)
- [Tauri VS Code 扩展](https://marketplace.visualstudio.com/items?itemName=tauri-apps.tauri-vscode)
- [rust-analyzer](https://marketplace.visualstudio.com/items?itemName=rust-lang.rust-analyzer)
