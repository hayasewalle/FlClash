# windows-x86 — FlClash32 原生外壳

32 位 Windows 版的 GUI。Flutter 没有 ia32 桌面目标，官方界面编译不出来，所以这里用 Rust + windows-sys 0.61 驱动同目录的 Concord 核心 `concord.exe`。阶段 B 已实现经典 0.8.92 Material You 风格五页 MVP，仍待 Windows 构建与真机验证。

`FlClash32.exe` 只从自身目录动态加载 `sciter.dll`；若 DLL 缺失、加载失败、API 不匹配、页面加载失败或初始化握手超时，回退到原来的 Win32 系统控件。仅从可信目录启动。HTML/CSS/JS 编入 EXE，资源回调只提供嵌入的样式表和脚本。脚本没有文件和套接字权限，不能指定控制器 URL、文件路径或命令。

## 五页 UI

- 仪表盘：启停核心、取消校验、切换模式（PATCH 后 GET 回读确认）、上传/下载速率和总量、内存、当前代理组与系统代理状态。未连接时不显示虚构的零流量。
- 配置：停止核心后可选取 `profiles` 中已有文件、从 URL 导入订阅或通过原生文件对话框导入。启动时校验并应用所选文件，不热切换。订阅地址不写日志，仍按原外壳行为保存在本地 `state.txt`，请勿分享此文件。
- 代理：展开组、选择 Selector/fixed 成员（PUT 后回读 `now` 确认）、单节点及整组测速、按延迟排序。自动组只可测速。低于 200 ms 为绿，200–499 ms 为黄，500 ms 起为红；失败或整组结果中缺席显示「超时」，未测显示「-」。测速参数 5 秒，HTTP 超时 13 秒。
- 规则：只读列表，按类型、内容、目标或序号搜索，每页 60 条，刷新更新命中数。
- 工具：开关系统代理、查看 `core.log` 末尾 16 KiB 和版本信息、打开配置目录。

控制器固定为 `127.0.0.1:9090`，Rust 在工作线程核验监听进程并通过 WinINet 直连，UI 线程经 `Window.this.xcall` 白名单轮询结果。两个界面共用进程、代理快照、导入和模式状态。

## 共用功能

- 订阅链接导入：WinINET 下载（HTTPS 走系统证书库），自动解码封装为 base64 的 YAML，普通 UTF-8 YAML 原样保存到 `%APPDATA%\FlClash32\profiles\subscription.yaml`
- 本地配置导入：文件选择框，复制到 `%APPDATA%\FlClash32\profiles\`，原文件不动
- 便携包在 EXE 旁预置 `geoip.metadb`、`GeoSite.dat`、`ASN.mmdb`；校验配置前只向核心 `home` 补齐缺失的库，不覆盖已有库（含别名），首次启动无需直连 GitHub 下载这三份库
- 启动/停止核心：先 `concord -t -c <运行时配置>` 校验，通过后 `concord run -c … -d …` 隐藏窗口运行，日志写 `%APPDATA%\FlClash32\core.log` 并在界面尾部显示
- 系统代理开关：HKCU `Internet Settings` 的 `ProxyEnable`/`ProxyServer=127.0.0.1:7890`，暂时清除 `ProxyOverride`，并用 `InternetSetOption` 刷新；关闭代理、退出、注销或核心异常退出时恢复这三个值
- 模式切换：规则/全局/直连，`PATCH http://127.0.0.1:9090/configs {"mode":…}`（WinINET 直连本机回环，无 TLS）
- 状态显示：核心运行状态、代理端口、当前模式（`GET /configs`），每秒轮询；请求失败时显示原因并保留上次确认的模式
- 记住上次订阅链接与配置（`%APPDATA%\FlClash32\state.txt`）
- 关闭窗口时核心在跑会弹窗确认（停核心 + 恢复代理后退出），没有托盘图标

运行时配置 `%APPDATA%\FlClash32\config.yaml` 是外壳生成的副本：顶层 `mixed-port: 7890`、`external-controller: 127.0.0.1:9090`、`allow-lan: false` 幂等补齐/钉死，顶层 `secret` 去掉（控制器只绑回环）。仅支持单文档 YAML 块映射；顶层流式映射、合并键和复杂键须先展开；不要引用被改写字段中定义的锚点。

## 局限

- 原生回退界面不含代理组、测速、流量和规则页。两个界面均不提供 TUN、WebDAV、按应用代理、规则编辑、自定义覆写、Tailscale 控件或自动更新。
- 订阅下载和控制器请求在后台执行，结果由窗口定时器处理；校验配置时可以点“取消校验”。

## 构建

```powershell
rustup target add i686-pc-windows-msvc
$env:CARGO_TARGET_I686_PC_WINDOWS_MSVC_RUSTFLAGS = "-C target-cpu=pentium4"
cargo test --target i686-pc-windows-msvc
node --test ui.test.js
cargo build --release --target i686-pc-windows-msvc
python fetch_sciter.py target/i686-pc-windows-msvc/release
```

产物 `target/i686-pc-windows-msvc/release/FlClash32.exe`（PE32 i386，SSE2 基线）。完整打包（核心 + helper + 外壳 + PE 校验）见 `.github/workflows/windows-x86.yml`。

CI 硬化（两个 x86 workflow 相同）：actions 全部按 commit SHA pin；构建 job 的 token 只有 `contents: read` 且 checkout 不持久化凭据，Win10 的 Release 由独立 job 以 `contents: write` 发布 artifact 里的 zip。helper 构建时注入 `CORE_NAME=concord.exe` 与本次核心的 `CORE_SHA256`（Win10 另按 tsnet 是否产出注入 `CORE_LIBRARY`），与 Win7 包一致。打包前对 `concord.exe` 跑 `-v`/`--help` 类冒烟、对 `helper.exe` 跑未知命令冒烟（证明加载器能解析导入、main 能跑；runner 是 x64 WoW64，不是 Win7 真机证明）。geo 数据除格式校验外还与 GitHub release asset digest 对照，`GeoSite.dat` 做完整 protobuf 解析；`concord_tsnet.dll` 若与 `concord.exe` 内嵌的 SHA-256 不符（缓存串包）直接打包失败。外壳尚无 checked-in `Cargo.lock`，故其 test/build 未加 `--locked`（生成方法见 `Cargo.toml` 顶部注释）；concord 与 helper 已 `--locked`。

Win7 目标、验证范围与验收项见 [WIN7.md](WIN7.md)。两个 workflow 都从 [c-smile/sciter-js-sdk](https://github.com/c-smile/sciter-js-sdk/tree/e3f9580f25a2ca09eca8b7a725c0af7ec4e80f54) 固定提交 `e3f9580f25a2ca09eca8b7a725c0af7ec4e80f54` 下载 `bin/windows/x32/sciter.dll`（4.4.8.34.9361，API v9，SHA-256 `08ea16fb3f0889a42a7d6654e8bb1332f248c115a82195bfa5e27eed7ec26687`）及 SDK 许可文本。下载、哈希、PE32、子系统版本或 Win7 导入检查失败均中止打包。

This Application uses Sciter Engine (http://sciter.com/), copyright Terra Informatica Software, Inc.
