# windows-x86 — FlClash32 原生外壳

32 位 Windows 版的 GUI。Flutter 没有 ia32 桌面目标，官方界面编译不出来，所以这里是一个原生 Win32 窗口（Rust + windows-sys 0.61，只用系统控件，无 WebView/egui 等重依赖），驱动同目录的 Concord 核心 `concord.exe`。

## 功能

- 订阅链接导入：WinINET 下载（https 走系统证书库），base64 返回自动解码，yaml 原样保存到 `%APPDATA%\FlClash32\profiles\subscription.yaml`
- 本地配置导入：文件选择框，复制到 `%APPDATA%\FlClash32\profiles\`，原文件不动
- 启动/停止核心：先 `concord -t -c <运行时配置> -d <home>` 校验，通过后 `concord run -c … -d …` 隐藏窗口运行，日志写 `%APPDATA%\FlClash32\core.log` 并在界面尾部显示
- 系统代理开关：HKCU `Internet Settings` 的 `ProxyEnable`/`ProxyServer=127.0.0.1:7890`，`InternetSetOption` 刷新；开之前保存原值，关闭/退出/核心异常退出时恢复
- 模式切换：规则/全局/直连，`PUT http://127.0.0.1:9090/configs {"mode":…}`（手写 HTTP/1.1，本机回环无 TLS）
- 状态显示：核心运行状态、代理端口、当前模式（`GET /configs`），1 秒轮询
- 记住上次订阅链接与配置（`%APPDATA%\FlClash32\state.txt`）
- 关闭窗口时核心在跑会弹窗确认（停核心 + 恢复代理后退出），没有托盘图标

运行时配置 `%APPDATA%\FlClash32\config.yaml` 是外壳生成的副本：顶层 `mixed-port: 7890`、`external-controller: 127.0.0.1:9090`、`allow-lan: false` 幂等补齐/钉死，顶层 `secret` 去掉（控制器只绑回环）。逐行文本处理，顶层 flow-style 映射与 YAML 锚点不理解——这类配置请先展开成普通块映射。

## 局限

- 功能子集：无节点列表/测速/连接视图/流量图/TUN 开关，见根目录 `README_X86.md`
- 订阅下载在后台线程做，但模式切换与状态轮询是同步的，核心接口无响应时界面最多卡约 1 秒

## 构建

```powershell
rustup target add i686-pc-windows-msvc
$env:CARGO_TARGET_I686_PC_WINDOWS_MSVC_RUSTFLAGS = "-C target-cpu=pentium4"
cargo build --release --target i686-pc-windows-msvc
```

产物 `target/i686-pc-windows-msvc/release/FlClash32.exe`（PE32 i386，SSE2 基线，Xeon E5 全系可跑）。完整打包（核心 + helper + 外壳 + PE 校验）见 `.github/workflows/windows-x86.yml`。
