# Windows 与 Linux 只读扫描原型

[English](README.md) · **简体中文** · [移植计划](../docs/porting-plan.zh-CN.md)

`0.1.0-alpha.1` 提供两个独立入口。用 `smd` 在终端扫描一个明确指定的目录，或打开 `smd-gui` 选择文件夹。两个入口都只读取目录项和文件元数据。扫描不会改动目标，不会清理文件。桌面运行时可能保存自己的界面缓存。

## 试用本地构建包

在空目录解压对应的 x86-64 预览包。Windows 运行 `smd-gui.exe` 或 `.\smd.exe scan . --json`。Linux 运行 `./smd-gui` 或 `./smd scan . --json`。图形版也接受一个目录作为启动参数，不带参数时等待选择。用右上角按钮切换中英文或深浅主题。按 F5 重新扫描。测试包未签名，未发布，暂不提供安装器或自动更新。

Linux 无桌面环境只需 CLI 包。可在没有显示服务器、会话总线或交互终端的普通账号下运行。无需安装 Node、GTK 或 WebKitGTK。CLI 预览包在 Debian 12 上编译，动态依赖 glibc 和 libgcc。Linux 桌面端需要 GTK 3、WebKitGTK 4.1 和图形会话，Windows 桌面端需要 WebView2。

## 从源码运行

从仓库的 `port/` 开始。使用 Rust 2024 edition，验证版本为 Windows Rust 1.100.0 MSVC 与 Linux Rust 1.100.1。Windows 需安装 MSVC C++ 构建工具及 Windows SDK，Linux 需 C 链接器。桌面端另见 [Tauri 构建依赖](https://v2.tauri.app/start/prerequisites/)。默认 workspace 成员不含 GUI。

```sh
cargo build --locked --release -p smd-cli
cargo run --locked -p smd-cli -- scan ./crates --json
cargo run --locked -p smd-gui -- ./crates
```

`smd scan --json -- <目录>` 可处理以短横线开头的名称。`SMD_LANG=zh` 或 `SMD_LANG=en` 控制 CLI 文案。`--json` 将单个摘要写入 stdout，诊断走 stderr。

| 字段 | 口径 |
|---|---|
| `files` / `unique_files` | 普通文件名数 / 按卷内完整文件身份去重后的文件数 |
| `directories` | 已进入的子目录数，不含所选根 |
| `logical_bytes` | 每个文件名各计一次逻辑长度 |
| `allocated_bytes` | 每个文件身份只计一次已知分配量，不含目录开销。克隆或去重区段仍可能重算，不能据此承诺删除后的收益 |
| `skipped` / `errors` | 按规则跳过的条目 / 读取或计量失败数。无权限目录中的内容未知 |

退出码 `0` 表示按规则完成，可能含跳过项。`1` 表示根或 I/O 错误，`2` 表示参数错误，`3` 表示有错误但仍返回部分统计。此摘要与 macOS 的 `things --json` 用途不同。

## 可复现实验

```sh
cargo fmt --all -- --check
cargo test --locked
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo tree --locked -p smd-cli -e normal,build
```

含 `--workspace` 的命令需要桌面开发库。Linux 普通账号另跑 `cargo test --locked -p smd-cli -- --include-ignored`，验证无法进入子目录时返回 3。以具有绕过文件权限能力的用户运行该负例会使结果失真。

用 Python 3 创建一个全新的合成目录，脚本会拒绝已存在的目录。它构造一个 2 MiB 文件、一个硬链接和一个 3 字节小文件，比较扫描前后内容哈希及硬链接关系。目录会保留供 GUI 对照。

```sh
python fixtures/sample.py target/Studio target/release/smd
cargo run --locked -p smd-gui -- target/Studio
```

Windows 将上面的 CLI 路径改为 `target/release/smd.exe`。Linux 的 Python 命令可能叫 `python3`。预期为 3 个文件名、2 个独立文件、1 个子目录、4,194,307 逻辑字节。分配量取决于文件系统。使用普通账号在无图形环境验证时，取消设置 `DISPLAY`、`WAYLAND_DISPLAY`、`DBUS_SESSION_BUS_ADDRESS`，将 stdin 接到 `/dev/null`，并用 `ldd target/release/smd` 核对动态依赖。

## 范围和限制

- Windows 仅接受本地固定盘，拒绝重解析点根，跳过重解析点及离线、召回标记项。Linux 依赖可用的 `openat2`（Linux 5.6+）和 `/proc/self/fd`。当前接受 ext 系列、XFS、Btrfs、F2FS、tmpfs 和 OverlayFS，拒绝其他类型的根。WSL 请选 Linux 内部目录。两端不跟随链接，不跨挂载点。
- 使用单线程遍历，去重内存随不同文件数增长，深目录可能触及句柄上限。目录在扫描期间变化会影响结果。仅在自己有权读取的本地目录试用。
- 仅验证 Windows、Debian 12 容器的 X11 虚拟显示、无桌面容器及 Ubuntu WSL 的 CLI。未验证原生 Wayland、全部卷类型或发行版。没有常驻服务、索引、排行、识别、预演、删除或回收功能。
- 样本依据为 macOS 基线 `7cd8dc8` 的 [扫描测试](../Packages/DiskCore/Tests/DiskCoreTests/DiskCoreTests.swift) 与 [CLI 编码](../Packages/DiskCore/Sources/smd/main.swift)。尚未取得真实 macOS 报告，后续须在隔离的 macOS 26 测试账号中以合成数据运行 `swift test` 和 `swift run smd things --json`，核对脱敏样本后再验证兼容性。`SMD_HOME` 只隔离状态，不限制扫描范围。
