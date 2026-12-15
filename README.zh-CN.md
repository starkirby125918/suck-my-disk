<p align="center">
  <img src="docs/images/icon.png" width="128" height="128" alt="SuckMyDisk 图标">
</p>

<h1 align="center">SuckMyDisk</h1>

<p align="center">
  一款又快又实在的 macOS 26 磁盘空间工具。<br>
  它认得出项目、渲染帧、开发缓存、本地模型和应用，告诉你哪些可以放心删。
</p>

<p align="center">
  <a href="README.md">English</a> · <b>简体中文</b>
</p>

<p align="center">
  <a href="https://github.com/kadaliao/suck-my-disk/releases/latest"><img alt="最新版本" src="https://img.shields.io/github/v/release/kadaliao/suck-my-disk"></a>
  <img alt="macOS 26 及以上" src="https://img.shields.io/badge/macOS-26%2B-blue">
  <a href="LICENSE"><img alt="许可证" src="https://img.shields.io/github/license/kadaliao/suck-my-disk"></a>
</p>

---

**Windows 与 Linux · `0.5.0-beta.2`** — [安装桌面端或独立命令行](port/README.zh-CN.md)。Windows 命令行安装器会把 `smd` 和 `suck-my-disk` 加入用户 PATH，图形版可自选安装目录；当前源码新构建的图形版以普通用户权限启动（公开 Beta2 预发布二进制仍是旧版管理员清单，需重新打包后生效）。Linux 服务器无需桌面即可扫描、预演清理和还原符合条件的项目。用 `smd-gui --demo` 体验合成数据。**确认清理会改动文件，部分记录会永久清除。** 用 `smd update` 检查更新。测试版使用经签名的更新清单，仍有[平台差异](docs/test-parity.zh-CN.md)。发布徽章、下文截图和安装说明对应 macOS。

用 AI 做东西的人，磁盘满得特别快：每个实验都带一份 `node_modules` 和 `.venv`，
Rust 有 `target`，渲染视频留下成千上万张帧，还有 uv、npm、Homebrew 的缓存，
Ollama 和 Hugging Face 的模型。按文件夹统计大小的工具只能告诉你空间在*哪儿*。
SuckMyDisk 告诉你那*是什么*、能不能重新生成、删了实际能腾出多少、以后怎么找回来。

![SuckMyDisk 概览：可用空间、按类别分段的容量条、能放心腾出多少](docs/images/zh-CN/overview.png)

## 亮点

- **认「东西」，不认文件夹。** 项目和它的构建产物、成片已经导出的渲染帧、开发缓存、
  本地模型、已安装的应用、应用数据、系统占用，各有各的列表。
- **知道你上次什么时候碰过它。** 活跃度来自 Claude Code、Codex 和 shell 历史，
  不只看文件日期。30 天没动的项目算作沉睡。
- **账算清楚。** APFS 克隆和硬链接只算一次。如果某个 `.venv` 是从 uv 缓存克隆出来的，
  单删它腾不出空间，SuckMyDisk 会直说，不会许给你拿不到的空间。
- **默认就安全。** 能重新生成的东西直接删除，恢复命令记进日志；你自己的文件移到废纸篓。
  iCloud、照片、`.git`、git 跟踪的文件和正在运行的程序在用的东西一概不碰；最近 7 天还在改的东西默认不勾。
- **实时。** 第一次扫描之后，索引通过 FSEvents 跟着磁盘走。再打开 App 大约一秒就追上，
  不用重新扫描。
- **卸载应用，或者只清它的缓存。** 每个装着的应用连同它在资源库里的数据一起列出来。
  卸载时应用和数据一起进废纸篓；也可以保留应用，只删它会自己重建的缓存。正在运行的应用不动。
- **外接磁盘也管。** 每块接着的磁盘有自己的页面：盘上的项目和渲染帧、方块图，以及单独的清理。
- **App 和命令行。** `smd` 和 App 共用同一个引擎、同一份索引，还能输出 JSON，
  给脚本和编程 Agent 用。
- **只在本机。** 磁盘上的任何信息都不离开这台 Mac：不收集数据，不用注册账号。
  唯一的网络请求是每天向 GitHub 检查一次更新，可以关掉。
- **中文和英文**，跟随系统语言，也可以在设置里自己选；浅色、深色外观同样可选。

## 它能找到什么

| 分类 | 例子 | 清理时会怎样 |
| --- | --- | --- |
| 项目 | `node_modules`、`.venv`、`target`、`.build`、`.next`，以及被 git 忽略的 `dist` | 直接删除，源码和 git 不动。恢复命令（`pnpm install`、`uv sync`、`cargo build`…）会记下来。 |
| 作品 | 渲染出来的帧文件夹（`00001.png`…） | 找到对应的成片才直接删除；找不到就移到废纸篓。 |
| 开发缓存 | uv、npm、pnpm、bun、Yarn、pip、Homebrew、Cargo、Xcode DerivedData、iOS 模拟器、Docker 构建缓存 | 工具有自带的清理命令就用它（`uv cache prune`、`brew cleanup`…），没有才直接删。 |
| 模型 | Ollama、Hugging Face、ModelScope、LM Studio | `ollama rm`、`hf cache rm` 或移到废纸篓。默认一个都不勾。 |
| 大文件 | 别的分类都没列出的安装包、磁盘映像和虚拟机、视频、压缩包、模型权重、「应用程序」以外的应用 | 移到废纸篓。默认不勾；git 跟踪的文件不列出。 |
| 应用 | 「应用程序」里的每个应用，连同它在 `~/Library` 里的文件夹（Application Support、Caches、Containers、Preferences…） | **卸载**：应用和数据一起移到废纸篓。**缓存**：删掉缓存、日志和窗口状态，应用和你的数据都留着。默认不勾；应用在运行时跳过。 |
| 应用数据 | 微信、Chrome、飞书、Notion、iPhone 备份… | 从不删除，只告诉你在应用里怎么清。 |
| 浏览器（隐私） | Chrome、Edge、Brave、Arc、Firefox 等 Chromium 和 Firefox 系浏览器的浏览记录、下载记录、Cookie、表单内容、上次的标签页和缓存；Safari 的缓存 | 从浏览器自己的数据库里清除记录，缓存直接删。永不预选；浏览器开着时跳过。Safari 的浏览记录只给指引。 |

| | |
| --- | --- |
| ![项目：不再碰的项目里的依赖和构建产物](docs/images/zh-CN/projects.png) | ![一键清理：每一项按处理方式分组列出](docs/images/zh-CN/clean-up.png) |
| ![应用：每个应用连同数据，可以卸载或只清缓存](docs/images/zh-CN/apps.png) | ![全盘：按类别着色的方块图](docs/images/zh-CN/whole-disk.png) |

<sub>截图来自演示模式（`--demo`），项目和大小都是虚构的。</sub>

## 系统要求

- macOS 26（Tahoe）或更新版本，Apple 芯片或 Intel 都行。
- 建议开启「完全磁盘访问」，数字才完整（见下文）。

## 安装

**Homebrew。**

```sh
brew install --cask kadaliao/tap/suck-my-disk
```

App 自带命令行 `smd`，Homebrew 会把它放进 `PATH`。App 会自己更新，`smd` 也跟着更新，所以 `brew upgrade` 默认跳过它，要用 brew 升级就加 `--greedy`。

**App。** 从 [Releases](https://github.com/kadaliao/suck-my-disk/releases/latest)
下载 `SuckMyDisk-<version>.dmg`，打开后把 SuckMyDisk 拖进「应用程序」。
（同一个 App 也有 `.zip` 版。）安装包用 Developer ID 签名，并经过 Apple 公证，
打开时不会弹安全警告。从 0.5.0 起，App 会从同一个页面自己更新（见[自动更新](docs/user-guide.zh-CN.md#自动更新)）。
`smd` 就在 App 里：想在终端里用，打开**设置**（⌘,），在「命令行」下点**安装**。
它会把 `/usr/local/bin/smd` 链接到 App 里的这份，要输一次管理员密码。

**只要命令行。** 不装 App 的话，用 `brew install kadaliao/tap/smd`，或者在同一个页面下载
`smd-<version>-macos.zip`，把 `smd` 放到 `PATH` 里的某个目录：

```sh
unzip smd-*-macos.zip
mkdir -p ~/.local/bin && mv smd ~/.local/bin/
smd help
```

这样装的 `smd` 不跟着 App 更新（Homebrew 装的用 `brew upgrade smd` 升级）。以后装了 App，就删掉它，改用 App 里的那份。

发布页上的 `SHA256SUMS` 列出了每个下载文件的校验值。

## 快速上手

1. **打开 SuckMyDisk。** 第一次会扫描整块磁盘，大约半分钟到一分钟。之后它实时跟着磁盘更新。
2. **开启「完全磁盘访问」**（系统设置 → 隐私与安全性 → 完全磁盘访问权限 → 加入 SuckMyDisk）。
   不开的话，桌面、文稿、下载、iCloud 云盘、其他 App 的数据和外接磁盘都会先跳过，
   而不是让 macOS 一个个弹窗问你。概览页会显示一条提示，点按钮直接打开对应的设置页。
3. **看概览。**「还能放心腾出」是预选项目的合计：只包括能重新生成的东西，
   或者工具自己会清理的缓存。
4. **点「一键清理」**，核对清单（分成「直接删除」「运行工具自带的清理命令」
   「移到废纸篓」三组），确认。
5. **剩下的你来决定。** 在侧边栏打开「项目」「开发缓存」「模型」或「应用」，
   勾上不需要的，再点底部栏的「清理…」。

在终端里：

```sh
smd things            # 看看空间被谁占了、能腾出多少（只读）
smd reclaim           # 预演预选的清理计划
smd reclaim --yes     # 真正执行
smd things /Volumes/Backup   # 外接磁盘
smd apps              # 装着的应用和它们的数据
smd uninstall Zoom    # 预演；--keep-app 只清缓存，加 --yes 真正执行
```

[使用指南](docs/user-guide.zh-CN.md)逐一介绍了每个界面和每条命令。

## 怎样保证安全

- 每一项在动手前都会再检查一遍。没通过检查的会跳过，并说明原因。
- 从不碰：iCloud 云盘、云存储文件夹（Dropbox、OneDrive、Google Drive）、
  照片 / 音乐 / 邮件 / 信息的资料库、钥匙串、`.ssh`、`.gnupg`、`.git` 里的任何东西、
  git 跟踪的文件、符号链接、正在运行的程序在用的文件。
- 最近 7 天还在改的项目产物和渲染帧默认不勾，你的文件会带一条提醒。勾上的就会清：列表里不会出现勾了却不让清的东西。
- 应用打开着的时候，它的条目都会跳过。卸载会先停掉应用留在后台运行的程序（以 root 运行的服务要靠卸载助手来停），
  再把东西移到废纸篓，可以放回；应用给所有用户装的其他组件（`/Library` 里的、特权辅助程序）不碰。
- 有自带清理命令的工具（uv、npm、pnpm、bun、Yarn、Homebrew、`simctl`、Docker），
  就运行它的命令，而不是删它的文件夹，因为工具自己知道哪些还在用。
  从不运行 `docker system prune`。
- 浏览记录和 Cookie 只在你亲手勾上、浏览器关着时才清，每个数据库在一个事务里完成。
  密码、书签、银行卡和扩展一律不碰。
- 每个操作都记进日志，包括实际腾出了多少空间、怎么恢复（`smd journal`、`smd wake`）。

## 文档

| | |
| --- | --- |
| [使用指南](docs/user-guide.zh-CN.md) | 每个界面、完整的 `smd` 命令说明、安全规则、隐私、卸载、常见问题 |
| [架构](docs/architecture.zh-CN.md) | 扫描器、实时索引、识别器和执行器是怎么配合的 |
| [贡献指南](CONTRIBUTING.zh-CN.md) | 构建、测试、约定、添加识别器 |
| [发布流程](docs/releasing.zh-CN.md) | 签名、公证、发布新版本（维护者用） |
| [更新日志](CHANGELOG.zh-CN.md) | 每个版本改了什么 |
| [安全](SECURITY.md) | 报告漏洞或误删数据的问题 |

## 从源码构建

需要 Xcode 26 或更新版本，以及 [XcodeGen](https://github.com/yonaskolb/XcodeGen)。

```sh
git clone https://github.com/kadaliao/suck-my-disk.git
cd suck-my-disk

# 命令行和测试（不需要 Xcode 工程）
cd Packages/DiskCore
swift build -c release        # .build/release/smd
swift test

# App
cd ../..
brew install xcodegen
xcodegen generate
open SuckMyDisk.xcodeproj
```

工程默认用维护者的证书签名。没有这些证书的话，在 Xcode 里选你自己的 Team，
或者用 ad-hoc 签名构建：

```sh
xcodebuild -project SuckMyDisk.xcodeproj -scheme SuckMyDisk -configuration Debug \
  -destination 'generic/platform=macOS' -derivedDataPath build/DerivedData \
  CODE_SIGN_IDENTITY=- DEVELOPMENT_TEAM= build
open build/DerivedData/Build/Products/Debug/SuckMyDisk.app
```

其余开发环境的配置见 [CONTRIBUTING.zh-CN.md](CONTRIBUTING.zh-CN.md)。

## 参与贡献

欢迎报告问题、补充识别器、改进翻译。请先读
[CONTRIBUTING.zh-CN.md](CONTRIBUTING.zh-CN.md)；凡是涉及删除文件的改动，
里面的安全规则没有商量余地。如果 SuckMyDisk 删了不该删的东西，
请按 [SECURITY.md](SECURITY.md) 里的方式报告。

## 许可证

MIT，见 [LICENSE](LICENSE)。
