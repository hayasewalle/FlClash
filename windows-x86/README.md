# windows-x86 — FlClash32 原生外壳

32 位 Windows 版的 GUI。Flutter 没有 ia32 桌面目标，官方界面编译不出来，所以这里是一个原生 Win32 窗口（Rust + windows-sys 0.61，只用系统控件，无 WebView/egui 等重依赖），驱动同目录的 Concord 核心 `concord.exe`。

## 功能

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

- 功能子集：无节点列表/测速/连接视图/流量图/TUN 开关，见根目录 `README_X86.md`
- 订阅下载和控制器请求在后台执行，结果由窗口定时器处理；校验配置时可以点“取消校验”。

## 构建

```powershell
rustup target add i686-pc-windows-msvc
$env:CARGO_TARGET_I686_PC_WINDOWS_MSVC_RUSTFLAGS = "-C target-cpu=pentium4"
cargo build --release --target i686-pc-windows-msvc
```

产物 `target/i686-pc-windows-msvc/release/FlClash32.exe`（PE32 i386，SSE2 基线，Xeon E5 全系可跑）。完整打包（核心 + helper + 外壳 + PE 校验）见 `.github/workflows/windows-x86.yml`。
