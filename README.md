# Paperca

Paperca 是一个本地优先的论文库与 PDF 阅读器，使用 Rust、Tauri 2 和 React，面向 macOS 和 Windows。

- 扫描选定目录中的 PDF，按文件内容去重，提取文献元数据并建立全文索引。
- 在应用内阅读 PDF，使用系统 OCR 处理扫描页，从内置浏览器将文献加入论文库。
- 通过配置的模型或外部助手搜索和分析论文。远程访问可使用自行部署的兼容中继。

## 从源码构建

准备当前稳定版 Rust、Node.js 24、Corepack，以及相应的 [Tauri 系统依赖](https://v2.tauri.app/start/prerequisites/)。Windows 使用 MSVC 和 WebView2。

在仓库根目录运行以下命令生成桌面可执行文件。

```sh
cargo install tauri-cli --version '^2' --locked
corepack pnpm --dir ui install --frozen-lockfile
cargo tauri build --no-bundle
```

只预览界面时，可以运行 `corepack pnpm --dir ui dev`，然后打开 `http://localhost:1420`。浏览器预览使用模拟数据。

[设计文档](docs/DESIGN.md) · [远程访问](docs/remote.md) · [存储布局](docs/SPACE.md)

## 许可证

Paperca 源代码采用 [Apache License 2.0](LICENSE)。书目测试数据来自各元数据提供方。第三方依赖和模型遵循各自的许可证。
