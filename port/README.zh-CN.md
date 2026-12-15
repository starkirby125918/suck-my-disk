# Windows 与 Linux · 0.5.0-beta.2

[English](README.md) · **简体中文** · [开发交接](../docs/HANDOFF.zh-CN.md) · [移植计划](../docs/porting-plan.zh-CN.md) · [测试对照](../docs/test-parity.zh-CN.md)

**用 `smd-gui --demo` 查看合成数据，或用 `smd things --root . --json` 查看当前目录的报告。** 本分支的独立命令行和 Tauri 桌面程序共用 Rust 引擎。macOS 版保留独立实现与发布流程。

**本版可以实际改动数据。** 扫描与预演会保存本地状态。确认执行后，程序可能把文件移入回收站、运行缓存清理工具或永久清除浏览器记录。首次试用请用测试账号和临时目录，先备份无法重建的内容。与 macOS 版的差异详见[测试对照](../docs/test-parity.zh-CN.md)。

## 下载与试用

从 [GitHub 预发布页下载 0.5.0-beta.2](https://github.com/starkirby125918/suck-my-disk/releases/tag/port-v0.5.0-beta.2)。更新清单使用 Ed25519 签名，Windows 文件未做 Authenticode 签名。把便携压缩包分别解压到空目录，在对应目录执行示例命令。从当前源码新构建的 Windows 图形版以普通用户权限启动（`asInvoker`），不再在启动时请求 UAC；已公开的 Beta2 预发布压缩包/安装器仍是旧版管理员清单，需重新打包后才会生效。

| 目标 | 发布文件 | 运行条件 |
|---|---|---|
| Windows 便携版 | `smd-windows-x64.zip` | `smd.exe` 可独立运行。`smd-gui.exe` 需要 WebView2。 |
| Windows 命令行安装器 | `smd-cli-0.5.0-beta.2-windows-x64-setup.exe` | 仅为当前用户安装，不依赖 WebView2。 |
| Windows 图形版安装器 | `smd-gui-0.5.0-beta.2-windows-x64-setup.exe` | 须已安装 Microsoft Edge WebView2 Runtime。 |
| Linux 命令行，含服务器 | `smd-linux-x64.tar.gz` | `smd` 需要兼容的 glibc 及系统库，无需桌面、GTK、WebKitGTK、Node、会话总线或交互终端。 |
| Linux 桌面 | `smd-gui-linux-x64.tar.gz` | `smd-gui` 需要图形会话、GTK 3 及 WebKitGTK 4.1。托盘功能取决于桌面和指示器库。 |

Debian 12 也可以单独安装 `smd-cli` 或 `smd-gui` 的 amd64 `.deb`。两包可共存，服务器只需 CLI。GUI 托盘建议使用 `libayatana-appindicator3-1`。从源码编译后，在 `port/` 中按目标执行 `bash packaging/debian.sh cli` 或 `bash packaging/debian.sh gui`，需 `dpkg-dev`、`binutils` 和 Python 3。

### Windows 安装

1. 升级前退出两个程序，备份整个 `%LOCALAPPDATA%\smd-port`，包括 SQLite 附属文件。0.4 和 0.5 共用 v3 状态库，从 0.3 及以前升级会迁移状态库，旧版无法打开新版库。请同时更新 CLI 和 GUI。回退须另行保留新版数据，再恢复旧版备份。
2. **命令行安装器**在当前用户的 `%LOCALAPPDATA%\Programs\SuckMyDisk\CLI` 安装两个等价命令，按需追加用户 `PATH`。关闭并重新打开终端，用 `smd --version`、`suck-my-disk --version` 检查。若同名命令优先，用 `Get-Command smd,suck-my-disk -All` 查看来源。卸载只移除能明确归属本安装器的路径项。
3. **图形版安装器**首次安装可选本地固定盘上尚未创建、当前用户可写的专用目录，例如 `D:\Apps\SuckMyDisk\GUI`。升级沿用原位置。需换路径时先卸载图形版，再重装。安装器本身以普通用户运行。
4. 用开始菜单、资源管理器或 `Start-Process .\smd-gui.exe -ArgumentList '--demo'` 启动。当前源码构建的安装版与便携版 GUI 均以普通用户权限启动，不主动请求 UAC；公开 Beta2 旧包仍沿用旧版启动提权行为。新构建使用当前登录用户的主目录和状态库，对无法核实的受保护/系统位置只显示限制或指引，不给普通 GUI 加管理员令牌。CLI 同样不主动提权。

缺少 WebView2 时图形版安装会停止。请从[微软](https://developer.microsoft.com/microsoft-edge/webview2/)获取常青版 x64 运行时，安装后再试。安装器不会下载运行时。可通过系统“已安装的应用”分别卸载两个组件，本地报告和还原记录会保留。安装器目前仅在隔离的 Wine 环境试运行，运行时检测使用模拟数据。仍需验证原生 Windows 安装和升级。

### Windows PowerShell（便携版）

```powershell
.\smd.exe --version
.\smd.exe scan . --threads 4 --json
.\smd.exe things --root . -v
.\smd.exe reclaim --root . --dry-run --json
Start-Process .\smd-gui.exe -ArgumentList '--demo'
```

### Linux 无桌面环境

在命令行包的目录运行。子 Shell 内的环境变量改动不会影响当前终端。将标准输入重定向到空设备可验证流程无需交互。

```sh
(
  unset DISPLAY WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS XDG_RUNTIME_DIR
  export SMD_LANG=en
  exec </dev/null
  ./smd scan . --threads 4 --json
  ./smd things --root . --json
  ./smd reclaim --root . --dry-run --json
  ./smd journal --root . --json
)
```

### 图形界面

Linux 在桌面包目录运行 `./smd-gui --demo`。演示模式的扫描、清理和还原都使用合成数据。两个平台不带参数启动时，可选文件夹、主目录或最近扫描的八个目录之一。选择最近目录时会复核目录和卷的身份。启动时传入目录则直接扫描。进度窗口显示实际已扫描的文件数和已分配字节。按 `F5` 重新扫描。

在分类、空间地图和时间线中查看结果。勾选项目后，核对预演路径和不可撤销的操作，再通过系统对话框确认。可直接选目录查日志，无需先扫描。Windows 的“应用”页可打开系统“已安装的应用”，日志页可打开系统回收站。支持托盘的桌面可以从托盘查看剩余空间和重新打开窗口。

**请求程序退出。** 在“项目”中勾选符合条件的 `.venv`、`venv`、`node_modules`、`target` 或 `.build` 产物。仅可请求退出目录内可唯一核实、属于当前用户且非提权的独立程序。先保存工作，再到原生确认框核对程序完整路径和 PID。只有明确确认才会发送请求：Linux 发送 `SIGTERM`；普通权限 Windows GUI 仅向同一用户/会话的已核实主窗口发送 `WM_CLOSE`，不会尝试关闭提权进程或其他用户程序。程序可能忽略请求，也可能退出并丢失未保存的改动。应用会重新扫描，清理需重新预演。不会强制结束程序，也不会自动重试清理。

自动刷新默认关闭。停留在概览页且没有操作时，程序可按变化重扫子树，并定期全扫。Windows 上用一次原生递归监听覆盖已扫描的目录树；其他平台订阅上限含根目录共 256 个目录。覆盖不足、事件丢失或原索引不完整时可能回退全扫。整卷扫描需要手动刷新，会跨卷识别项目和作品；如果该卷包含当前用户的主目录，该子树还会纳入常规主目录分类，但不会借用其他用户的主目录。不包含当前用户主目录的外接卷仍只识别项目和作品。程序关闭后没有后台服务记录变化。

## 命令速查

用 `smd --help` 查看语法。表中假定 `smd` 已在搜索路径里，直接运行解压包时请改为 `.\smd.exe` 或 `./smd`。以 `--root <dir>` 让报告、预演、历史和日志使用同一范围。未指定时，报告默认扫描当前用户的主目录。用 `SMD_LANG=zh` 和 `SMD_LANG=en` 选择命令行语言。使用 JSON 时结果写入 stdout，诊断写入 stderr。

| 命令 | 行为 |
|---|---|
| `scan <dir>... [--threads N]` | 须明确给出至少一个目录。可指定 1–64 个工作线程。目录名以短横线开头时用 `scan --json -- <dir>`。同卷的嵌套根会合并。 |
| `top [path] [-n N] [--rescan]` | 按分配量排列直接子项，默认取前 25 项。可能读取一小时内的缓存。 |
| `bench [dir] [--threads N]` | 测量建立索引的耗时，默认依次测试 1、4、8、16 线程。建议指定目录，否则使用 `~/workspace`。 |
| `things [volume] [--days N] [--rescan] [-v]` | 重新生成报告。默认按 30 天判断项目休眠。近期产物改动和重建证据不足会影响预选。 |
| `reclaim [volume] [--select 1,2] [--add 3] [--remove 4]` | 预演选中项。仅指引的条目不编号。依次替换预选、追加、最后排除。 |
| `hibernate <project>` | 预演指定项目中可操作的可重建产物，包含需要手动复核的条目。相对项目路径从扫描根目录算起。 |
| `wake <project>` | 显示该项目路径下已完成操作的恢复提示，不运行任何命令。 |
| `apps [--rescan]` | 列出范围内可识别的应用，覆盖率取决于本地目录结构。 |
| `uninstall <app> [--keep-app]` | 只接受唯一匹配且支持操作的目标。独立 AppImage 可移入回收站，只清缓存需要可验证的缓存项。系统安装包及 Windows 已安装程序仍应使用系统管理工具。Linux 主目录扫描会列出 `~/.local/share/flatpak/app` 下当前用户的 Flatpak 部署；仅在普通非 root 用户的主目录扫描、存在可信 `/usr/bin/flatpak` 且部署通过 active/commit/权限校验时，可手选并预演对精确 app/arch/branch 执行 `flatpak --user uninstall`。此项永不预选，会永久移除该应用安装但保留用户数据与共享 runtime，且无法通过 SMD 还原；未通过校验时仅显示指引。Windows 上报告仍只读列出当前用户非框架 MSIX/Store 应用，指引到 Windows“已安装的应用”卸载，不直接移除 MSIX 包。 |
| `journal` | 查看所选范围内最近 500 条操作记录和可用的还原编号。 |
| `restore <id>` | 使用 Linux 日志中的还原编号预览还原到原位置。不能用路径或清理计划编号代替。 |
| `history` / `volumes` | 查看每日采样或列出可识别的本地卷根。将卷根作为位置参数传给 `things` 和 `reclaim`，按外接卷规则仅识别项目与媒体。 |
| `update [--channel stable或beta] [--from <目录>] [--stage <新目录> 或 --install --yes]` | 默认只查新。可离线读取带签名的新版镜像。暂存和安装互斥。 |
| `update --check <bundle> [--stage <new-directory>]` | 验证本地更新包。显式指定暂存目录后解包到新位置，不启动程序。 |

## 预演、确认与恢复

1. 先运行 `smd things --root <dir> -v`。阅读操作、理由、警告和恢复提示。不能仅凭文件时间或成片匹配就判断源素材可丢弃。
2. 用 `smd reclaim --root <dir> --dry-run --json` 预演。核对实际编号后才使用类似 `--select 2,5 --remove 5` 的参数。按编号选择需要同一份缓存报告、范围、语言和休眠天数。要刷新时先重新生成报告，再重新选择。
3. 核对 `items`、`warnings`、`planId` 和 `expiresAt`。确认后才在同一命令及目标上追加 `--yes --plan <planId>`，去掉选择参数、`--dry-run`、`--threads` 和 `--rescan`。计划 10 分钟后过期，重新扫描可能使它提前失效。单独传入 `--yes` 会被拒绝。
4. 按一次 `Ctrl+C` 请求取消，再次中断会强制退出。用 `journal --root <dir>` 查看 `done`、`skipped`、`failed`、`stopped`、`interrupted` 或 `review`。组合操作可能已完成部分步骤。若移动后出现 `review`，请人工核对原位置和回收站，不要重试。
5. 清空回收站前，先在日志中查还原编号。没有凭据时请用系统回收站还原。`wake` 仅展示重建建议。**工具清理和浏览器记录擦除无法通过回收站撤销。**

### Linux 还原，含无桌面服务器

1. 用原扫描根运行 `smd journal --root <dir> --json`。在 `recoveries[]` 中核对路径，复制 `restored` 为 false 的 `id`。
2. 用 `smd restore <id> --root <dir> --json` 核对 `recovery.path`、`planId` 和 `expiresAt`。保持原扫描根、用户账号和状态目录一致。
3. 确认后运行 `smd restore <id> --root <dir> --yes --plan <planId>`，使用这次还原预演的计划编号。计划只能使用一次，十分钟后过期。结束后检查原位置和日志。

也可在桌面“清理日志”选择“还原到原位置”，核对原生确认框。原位置已有同名文件、父目录被替换、回收站文件被改动等情况会阻止还原。程序不会重建缺失的父目录或覆盖现有项目。请同时保留回收的文件与 `.trashinfo`。仍有外部硬链接等项目可能需手动恢复。Windows 通过系统回收站还原。

### 哪些操作会改动数据

- **文件。** 执行前会重扫并核对目标、卷与文件身份、Git 状态和进程信息。文件和目录清理采用回收方式，包括可重建的项目产物。进程检查可能漏掉部分已打开的文件，请先关闭相关应用。无法核实的操作可能被跳过。
- **缓存。** 直接调用工具仅限 Linux 上已核验的 `bun` 与 `uv` 适配器，要求程序可信、缓存布局符合预期且 Landlock 写入限制生效。明确核实缺少 Bun 时，扫描主目录可能提供手动回收未共享的默认 `.bun/install/cache` 的选项。自定义路径、布局不明或预演后出现工具都会阻止这条回退路径。未找到可核验适配器时，默认的 npm、pnpm、Yarn、pip、Cargo registry 和 Puppeteer 缓存目录也可手选移入回收站；它们永不预选，清理前请先关闭使用该缓存的程序。
- **浏览器配置。** 先关闭浏览器并备份配置。部分 Chromium 与 Firefox 系浏览器可手动清除本机历史、Cookie、表单记录或 Chromium 下载列表。清除 Cookie 可能使登录失效。候选 SQLite 库限 8 MiB 以内。只支持精确匹配的版本和表结构，实测仅用合成库。真实配置常因额外表、活动日志、WAL 模式或锁退回指引。同一库的不同操作须分别预演。不提供密码或书签删除。
- **媒体与模型。** 只有目录中全是连续编号的 PNG 或基线 JPEG 帧、至少 300 张且分配量达到 50 MB，才可能手选移入回收站。扫描器逐张读取候选帧的完整文件，每张上限 8 MiB，核对图像结构和尺寸一致性，不解码像素。编号缺口、EXIF、其他文件、链接、子目录、Git 跟踪或核验不完整都会阻止整目录操作。成片匹配仅作提示，绝不预选帧目录。勾选前请先备份原帧。Ollama 模型仍仅提示，但会列出每个模型对应的 `ollama rm` 与 `ollama pull` 命令。默认 Hugging Face、ModelScope 缓存库中的模型仓库目录、LM Studio 模型目录和已核实的独立 GGUF 文件可以手动移入回收站。请先关闭使用模型的程序并确认可以重新下载；这些项均不会预选。

## 读懂结果

单根的 `scan --json` 返回单份摘要。多根输入返回分根摘要列表。`things --json` 报告包含 `things[].items[]`。字段和动作结构尽量沿用 Swift 模型，仍需用真实 macOS 报告做完整对照。

| 字段 | 口径 |
|---|---|
| `files` / `unique_files` | 普通文件名数量及卷内去重后的文件数量。 |
| `directories` | 检测到的子目录数量，不含根。目录本身可被列出，内部文件可能不可读。 |
| `logical_bytes` / `allocated_bytes` | 逻辑长度按名称累加，已知分配量按文件身份去重，不含目录自身开销。克隆或共享区段仍可能重叠。 |
| `skipped` / `errors` | 按规则主动跳过的条目数，以及读取或计量失败数。 |

同一文件的硬链接可能分布在多个子树，不能将各子树占用直接相加。预演的 `recycledBytes` 对将移入回收站的分配量去重。`linkedBytes` 是其中仍有未选中硬链接的部分，已经包含在前者中。`freed` 是保守估算的立即释放量，当前为零。可用空间的变化也可能来自其他进程。

退出码 `0` 表示按排除规则成功完成，`1` 表示运行或读写错误，`2` 表示参数无效，`3` 表示部分结果或有未完成项，`4` 表示操作不受支持或计划被拒绝，`130` 表示中断。部分扫描仍可能返回有效 JSON。仅主动跳过链接不会触发 `3`。

## 本地数据和限制

**从 0.3 及更早版本升级。** 退出两端并备份整个状态目录。首次打开时，数据库从 v1/v2 升级到 v3，保留历史、日志、最近目录和还原凭据。旧快照需重扫。新索引、报告和每日历史按 256 KiB 分块，在同一事务中保存，避免大目录触发 SQLite 的 `string or blob too big`。若保存失败，桌面可只读浏览本次扫描。检查提示、磁盘剩余空间和状态目录可写性，重扫成功后再清理。

- **存储。** 命令行与桌面端共用 `smd.sqlite`，其中包含快照、历史、短期计划、最近目录、还原凭据和操作记录。Linux 使用 `$XDG_STATE_HOME/smd-port` 或 `$HOME/.local/state/smd-port`，Windows 使用 `%LOCALAPPDATA%\smd-port`。普通权限下绝对路径 `SMD_HOME` 可覆盖状态目录。Windows 提权进程拒绝该覆盖，启动前请取消设置。它**不会**限制扫描范围或重定向回收站。建议放在测试树外的私有本地目录。
- **隐私。** 生成报告时可能读取元数据、部分文件头、应用清单、浏览器配置库和本机活动时间。状态库、日志和 JSON 可能包含路径、标题、恢复指令及使用习惯。分享前请脱敏。备份状态前请关闭两个入口，并保留 SQLite 附属文件。卷锁可位于运行时目录或临时目录。WebView 偏好与缓存单独存储。桌面设置可清除最近扫描快捷入口，文件、报告、历史与还原记录保留。针对项目产物发出退出请求时，程序会核对本机进程身份。Linux 回收与还原为核对内容可能读取整个目标文件或目录。
- **Linux。** 需要 Linux 5.6+ 上可用的 [`openat2`](https://man7.org/linux/man-pages/man2/openat2.2.html) 与 `/proc/self/fd`。允许扫描 ext、XFS、Btrfs、F2FS、tmpfs、OverlayFS、FAT、exFAT 和内核 ntfs3。不支持网络共享和 FUSE 根。[回收站](https://specifications.freedesktop.org/trash/latest/)使用同卷的 `$XDG_DATA_HOME/Trash` 或 `$HOME/.local/share/Trash`，其他卷使用经核验的 `.Trash/$uid` 或 `.Trash-$uid`。没有可用回收位置时移动失败。
- **Windows。** 可扫描本地固定盘或可移动盘，跳过重解析点、离线项及带召回标记的对象。回收仅限有桌面 Shell 的本地固定 NTFS 盘，使用短于 260 个 UTF-16 码元的普通盘符路径。Shell 否决与结果核验已用模拟回调及隔离 Windows 11 VM 验证：回收/还原、禁用回收站和超配额目标都会拒绝且不永久删除。
- **两端。** 扫描限于所选卷，不跟随链接。跳过 `.ssh`、`.gnupg` 和 `.dsh` 等受保护路径。不安装提权助手。索引内存随条目数量增长。文件系统、原生 Wayland 会话、可移动盘和发行版尚未全部验证。

## 软件更新

0.4 及更早版本请先手动安装一次带公钥的 0.5 版本。在 **设置 → 软件更新** 选择稳定版或 Beta。默认跟随构建通道。稳定版只接收正式版本，Beta 也接收更新的正式版。首次检查至少等启动 30 秒，之后正常间隔 24 小时，失败 1 小时后重试。上次检查时间和偏好保存在本机。默认开启自动检查，下载和安装需另行开启。

- 更新源固定为本分支的 [GitHub Releases](https://github.com/starkirby125918/suck-my-disk/releases)。检查会向 GitHub 发送请求和程序版本，不发送扫描内容。关闭自动检查可保留手动检查。HTTP 403 时请核对网络策略或使用本地镜像，HTTP 429 或响应头有明确限流信息时请稍后重试。演示模式不检查。未内置公钥的自行构建版会禁用更新。
- 扫描、清理、预演或报告只读时暂停更新。已下载内容只在本次运行的内存中保留；Windows 交接还会把已验签安装器写入本机应用数据目录下的自有缓存。可审阅更新说明并立即安装，或经原生确认授权本次退出时安装。更改通道或偏好会撤销授权。退出时安装要求已下载并验签。更新后手动重新打开。内置更新公钥的版本启动时会清理版本不高于当前运行版本的自有已验签安装器缓存目录；更新的、无法识别或仍被占用的条目会保留。
- Windows 安装版交给同一桌面用户的安装器，可同步已安装的 CLI。交接后分别检查版本。单组件安装失败时尝试恢复旧目录，两组件分别提交。管理员身份与桌面不符时改用原登录用户的普通终端。Windows 便携版只提供暂存，手动换版本。
- Linux 的 `/usr/bin` 版本请用已配置的可信 APT 源升级，自动升级由系统策略管理。本地测试包不会添加源。Linux 用户自有的便携版可在原位置交换当前组件，保留 `smd.previous-*` 或 `smd-gui.previous-*`。校验失败时自动尝试换回。禁止 root、共享文件、非私有目录或系统位置自替换。
- 应用内安装前如存在状态库，会将一致的副本保存至状态目录下的 `before-<版本>-*.sqlite`。备份失败会停止安装。恢复前关闭两个入口并备份最新状态，避免覆盖后续清理日志。Windows 安装缓存和旧版备份保留在本机；按上条，仅启动时清理已过期且可核实的安装器缓存。系统包升级和手动安装前请自行备份。

```sh
smd update --json
smd update --channel stable
smd update --stage ./next-version
smd update --from ./signed-mirror --channel beta --json
```

确定更新时，用相同参数追加 `--install --yes`，去掉 `--stage` 和目录。该命令安装执行时最新的合格版本，若需指定某次发布请用 `--from`。镜像需含 `smd-update.json`、`smd-update.json.sig` 及相应组件。镜像模式不会回退联网。暂存目录必须新建，Linux 暂存文件没有执行位。当前版本及更早版本会被拒绝。Windows 安装请求返回 `pending: true` 表示已交接，下次启动后核对版本。

维护者可用 [release.py](packaging/release.py) 构建、汇总并核验七个产物，再用 [apt_repo.py](packaging/apt_repo.py) 准备独立签名的本地仓库。签署原始清单，按 `port-v<版本>` 创建发布，Beta 标记为预发布。更新说明写入签名清单，默认有效期 30 天，最长 90 天。发版工具不会上传文件。首次安装请通过单独可信渠道确认来源，勿信任下载目录自带的公钥。

### 兼容旧版离线格式

校验目录需包含 `release.json`、`release.json.sig`、`SHA256SUMS` 和对应压缩包。程序核对 Ed25519 签名、版本信息、哈希及包内结构。未在编译时内置 `SMD_UPDATE_PUBLIC_KEY` 的版本会拒绝验证。不能用运行时环境变量指定信任来源。Linux 命令行验证命令行包。图形版可在设置中验签，再选择暂存位置的父目录。解包前将再次验签，并核对是否仍为审阅过的包。

以下示例假定 `./bundle` 含有效签名的更新包。暂存参数可省略，目标须位于更新包外、私有且可写的父目录中，且事先不存在。程序不会下载、自动替换或启动新版本。

```sh
smd update --check ./bundle --json
smd update --check ./bundle --stage ./next-version --json
```

维护者可在 `port/` 中运行 `cargo run --locked --release -p smd-engine --example update_preflight -- <发布目录>`，按总校验表检查三个便携包的摘要、版本标记、可执行文件头和包内结构。四个安装包需另验。预检离线运行，不签名、不执行包内程序。只有稳定版可追加 `--draft <新目录>`，生成供审核的独立更新清单草稿，未签名且有效期 30 天。暂存时会复核完整签名清单，含其他平台的条目。

## 从源码构建

从仓库的 `port/` 开始，准备支持 Rust 2024 edition 的工具链，并为内置 SQLite 准备 C/C++ 编译环境。Windows 使用 MSVC 工具链及 Windows SDK。Linux 安装编译器、链接器和构建工具。Cargo 默认 workspace 成员不含 GUI。

```sh
cargo build --locked --release -p smd-cli
cargo run --locked -p smd-cli -- scan ./crates --threads 4 --json
cargo run --locked -p smd-cli -- things --root ./crates --json
```

桌面构建还需要 [Tauri 构建依赖](https://v2.tauri.app/start/prerequisites/)。Debian 请核对 `libwebkit2gtk-4.1-dev`、`libgtk-3-dev`、`libayatana-appindicator3-dev`、`libxdo-dev`、`librsvg2-dev`、`libssl-dev` 和 `pkg-config`。Debian 12 运行库包括 [`libwebkit2gtk-4.1-0`](https://packages.debian.org/bookworm/libwebkit2gtk-4.1-0) 和 [`libayatana-appindicator3-1`](https://packages.debian.org/bookworm/libayatana-appindicator3-1)。

```sh
cargo build --locked --release -p smd-gui
cargo run --locked -p smd-gui -- --demo
```

Windows 请用资源管理器或 PowerShell `Start-Process .\target\release\smd-gui.exe -ArgumentList '--demo'` 启动。以下桌面端 `cargo run` 命令适用于 Linux，Windows 普通权限下直接使用 Cargo 启动可能报错 740。桌面测试程序仍以调用者权限运行。

### Windows 安装器构建

Windows 公开构建使用用户目录外的独立 Cargo 缓存和临时目录，配合全新构建目录和 Rust 路径映射。[rustc 路径映射](https://doc.rust-lang.org/rustc/remap-source-paths.html)可能遗漏原生依赖中的路径。组包时检查 Windows 程序的 UTF-8 和 UTF-16LE 内容，发现用户目录路径即停止。

在仓库根运行，需 Python 3.11+、Unicode NSIS 3、MSVC x86/x64 构建工具、Windows SDK、CMake 和 NASM。此例用独立目录构建测试版。打包脚本拒绝覆盖同名安装器。`--check` 检查已有包，不运行安装程序。

```powershell
cargo build --manifest-path port/Cargo.toml --target-dir port/target/auto-release --release --locked -p smd-cli -p smd-gui
python -B port/packaging/windows.py both --out windows-052 --release port/target/auto-release/release
python -B port/packaging/windows.py both --out windows-052 --release port/target/auto-release/release --check
```

产物在 `port/target/windows-052`。若使用了 Cargo 默认输出目录，则运行 `python -B port/packaging/windows.py both` 和 `python -B port/packaging/windows.py both --check`。

## 复现检查

回到 `port/` 目录。使用隔离测试账号，合成目录与状态目录、回收站分开。Windows 将 `target/release/smd` 替换为 `target/release/smd.exe`。测试脚本需 Python 3.10+ 和 Node。

**无桌面检查。** 检查依赖并执行默认 workspace 测试。验收脚本使用临时数据，在 Linux 实测文件移动。压力脚本自行创建和清理临时树，独立核算总量和内容哈希，仅中断自己的测试子进程。

```sh
cargo test --locked
cargo tree --locked -p smd-cli -e normal,build
python fixtures/acceptance.py target/release/smd
python fixtures/stress.py target/release/smd --files 100000 --threads 1 4 8
```

Linux 上另以普通用户运行 `ldd target/release/smd` 和 `cargo test --locked -p smd-cli -- --include-ignored`，确保拒绝访问测试不会被高权限绕过。

**桌面检查。** 覆盖整个 workspace 需要桌面开发库。Node 测试使用模拟的界面通信接口。还需在目标桌面启动程序，对照 `target/Studio` 与命令行结果。样本脚本要求目录尚不存在，生成后会保留以供核对。

```sh
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
node --test fixtures/gui.test.js
python fixtures/sample.py target/Studio target/release/smd
cargo run --locked -p smd-gui -- target/Studio
```

### 大目录与版本对比

在本版和旧版的 `smd-engine/examples/` 中使用相同的 `scan_profile.rs`，分别执行 `cargo build --release --locked -p smd-engine --example scan_profile`。运行 `python -B fixtures/compare_scans.py <旧版示例路径> <新版示例路径> --files 30000 --threads 1 8 --rounds 5`。该脚本先预热，再在同一棵临时树上交替运行，比较原生路径、身份、时间、链接、分配量、错误及分类结果。仅在分类时固定实时可用空间，另按原值检查缓存往返。

0.4.0-beta.1 相对 0.3.0-beta.1，8 线程下索引、分类与保存索引合计中位数，Windows 为 1.103 → 0.900 秒，Debian 容器为 0.217 → 0.139 秒。各组逐项摘要和独立清单一致。这里只统计三个阶段，不含 GUI、完整报告写入或读取缓存。下表是另一组独立的 CLI 测量。

用 `cargo test --release --locked -p smd-engine --lib -- store::snapshot::tests --include-ignored --test-threads=1` 运行默认上限回归，需预留约 1 GiB 内存和 1.1 GB 临时空间。Windows 原生非破坏性检查用 `python -B fixtures/windows_safety.py target/release/smd.exe`，真实回收仅在 Windows Sandbox 来宾中单独测试。Linux 桌面用 `python3 -B fixtures/linux_gui.py /usr/bin/smd-gui`，依赖见脚本。

### 10 万文件压力测试

10 万个文件名的样本含 99,998 个独立文件、426 个子目录，逻辑总量 143,759,131 字节。两端的三种并行度均与独立清单一致。拒绝访问返回 `3`，中断返回 `130`，原始清单保持不变。

| 系统 | 分配字节数 | 1 / 4 / 8 线程耗时（秒） | 采样驻留内存峰值（字节） |
|---|---:|---:|---:|
| Windows 11 x64 | 5,412,640 | 9.9244 / 3.6452 / 2.8757 | 41,390,080 |
| Debian 12 x64 容器 | 29,310,976 | 0.6836 / 0.4698 / 0.4674 | 27,328,512 |

以上为 0.4.0-beta.1 的 `stress.py` 单次实测，耗时含进程启动和索引落盘。文件系统、机器负载及操作系统缓存不同，数据仅作各自环境的参考。验证范围和缺口见 [测试对照](../docs/test-parity.zh-CN.md)。
