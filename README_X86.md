# FlClash 32 位 Windows 版（FlClash32）

给 **32 位 Windows + Xeon E5 全系**的 FlClash。官方版是 Flutter 桌面应用，Flutter 没有 ia32（32 位 x86）桌面目标，官方 GUI 在 32 位系统上根本编译不出来。所以这个版本不是把官方界面硬编译一遍，而是：

- **原生 Win32 外壳** `FlClash32.exe`（`windows-x86/`，Rust + windows-sys，同目录的 `sciter.dll` 加载嵌入式五页 UI，初始化失败回退系统控件）
- **Concord 核心 i686 构建** `concord.exe`（与官方版同一个核心，子模块打 `patches/concord-i686.patch`）
- **helper i686 构建** `helper.exe`（官方 `services/helper`，带 windows-service feature）

## E5 全系兼容依据

Xeon E5 v1/v2 没有 AVX2（v3 起才有），所以本仓库构建的二进制按 **i686 + SSE2 基线**编译。预编译的 Sciter 引擎仍需在目标 CPU 上验证：

- Rust：`CARGO_TARGET_I686_PC_WINDOWS_MSVC_RUSTFLAGS=-C target-cpu=pentium4`
- C/C++（BoringSSL / aws-lc）：MSVC x86 默认即 SSE2，另显式 `CFLAGS/CXXFLAGS=/arch:SSE2`；这两个库的汇编是运行时 CPU 检测分发的，只在 CPU 支持时才走 AVX 路径，E5 v1 上自动走 SSE2 路径
- Go（Tailscale 库，若构建成功）：`GO386=sse2`，cgo C 侧 `-march=pentium4 -msse2`
- CI 对每个 exe/dll 校验 PE 头：Machine 必须是 `0x14c`（i386）、可选头 Magic 必须是 `0x10b`（PE32），混入 x64 二进制直接构建失败

## 功能（最小可用集）

- 订阅链接导入（WinINET 下载，支持 HTTPS；自动解码封装为 base64 的 YAML，普通 UTF-8 YAML 原样保存）
- 本地 `config.yaml` 文件导入
- 启动/停止核心（启动前先跑 `concord -t` 校验配置，校验不过把核心的报错弹出来）
- 系统代理开关（写 HKCU Internet Settings，关闭代理、退出、注销或核心异常退出时恢复原值）
- 模式切换：规则 / 全局 / 直连（核心 REST API `PATCH /configs`）
- 状态与核心日志尾部显示
- 记住上次的订阅链接与配置，下次打开自动恢复

运行时配置是外壳在 `%APPDATA%\FlClash32\config.yaml` 生成的副本，不动你的原文件。副本里顶层 `mixed-port` 固定 7890、`external-controller` 固定 `127.0.0.1:9090`、`allow-lan` 固定 `false`，顶层 `secret` 会被去掉（控制器只绑回环，这样模式切换才能连上）。仅支持单文档 YAML 块映射；顶层流式映射、合并键和复杂键须先展开；不要引用被改写字段中定义的锚点。

## 与官方版的差异 / 局限

- 阶段 B 五页 MVP 另提供流量与内存、配置切换、代理组与节点测速、只读规则搜索和工具页。回退界面仅有上述最小功能集。没有连接视图和主题设置。
- **没有 TUN 开关**：核心里编进了官方 x86 版 `wintun.dll`（0.14.1，CI 从 wintun.net 下载并校验 SHA-256 后嵌入），但外壳没有接 TUN 开关、也没有走 helper 提权流程；自己在配置里写 `tun:` 并以管理员身份运行核心理论上能开，**未验证**
- Tailscale（`concord_tsnet.dll`）：CI 会尝试用 Go `GOARCH=386` + i686 MinGW 真构建；若 Go 386 构建失败，核心按上游设计只警告、照常打包，只是没有 Tailscale 功能（构建日志里会有 warning，zip 里没有这个 dll）
- 关闭窗口时若核心在跑，会弹窗确认，确认后停核心、恢复系统代理再退出（没有托盘最小化）
- CI 找到 VS redist 时会打包其中的 VC++ x86 运行库 DLL；否则目标系统需安装 VC++ x86 运行库

## 下载 / 构建

- 下载：本仓库 Releases 里的 `FlClash-<版本>-windows-x86-portable.zip`（打 `v*` tag 时由 CI 自动附上），或 Actions 里 `windows-x86` 工作流的 artifact。解压后运行 `FlClash32.exe`，`concord.exe`/`helper.exe` 必须和它同目录。
- 保留同目录预置的 `geoip.metadb`、`GeoSite.dat`、`ASN.mmdb`，首次启动就不必直连 GitHub 下载这三份库。外壳只向 `%APPDATA%\FlClash32\home` 补齐缺失的库，不覆盖已有库（含核心识别的别名）。来源和校验值见 `GEO-DATA.txt`。
- 本地构建（64 位 Windows 上交叉编译即可）：装 Rust 1.100.0 + `rustup target add i686-pc-windows-msvc`、NASM、Go 1.27.3、llvm-mingw（cgo 用），然后照 `.github/workflows/windows-x86.yml` 的步骤走：给 `concord` 子模块打补丁、把官方 wintun zip 里的 `bin/x86/wintun.dll` 放到 `concord/assets/wintun/x86/`，再分别构建核心、helper、外壳。

## 上游

- FlClash：https://github.com/concord-net/FlClash （GPL-3.0）
- Concord 核心：https://github.com/concord-net/concord
- wintun：https://www.wintun.net/ （DLL 按其 Prebuilt Binaries License 随包分发，许可文本在 zip 内 `wintun-LICENSE.txt`）
- Sciter：`c-smile/sciter-js-sdk` 提交 `e3f9580f25a2ca09eca8b7a725c0af7ec4e80f54`，随包附 `sciter-sdk-LICENSE.txt`。

This Application uses Sciter Engine (http://sciter.com/), copyright Terra Informatica Software, Inc.
