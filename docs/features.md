# iwRemote 完整特性、架构与构建参考 (`v3.1.10`)

> 本文档完整收录 **iwRemote** 的核心技术细节、手势矩阵、CLI 参数、安全架构、源码构建与常见问答。日常快速上手请返回 [README](../README.md)。

## 目录

- [1. 无服务端 P2P 发现、WoL 唤醒与可选零知识中继](#1-无服务端-p2p-发现wol-唤醒与可选零知识中继)
- [2. 移动端桌面界面适配（Snug 协同 / Windows 内置）与硬件 H.264 流媒体](#2-移动端桌面界面适配snug-协同--windows-内置与硬件-h264-流媒体)
- [3. 零暴露安全与锁屏穿透](#3-零暴露安全与锁屏穿透)
- [4. 移动端、iPad Pro 妙控键盘与 Apple Pencil 引擎](#4-移动端ipad-pro-妙控键盘与-apple-pencil-引擎)
- [5. 开发者工作台与自更新](#5-开发者工作台与自更新)
- [6. 无头宿主机 CLI 参数与网络端口](#6-无头宿主机-cli-参数与网络端口)
- [7. 安全架构与密码学原语](#7-安全架构与密码学原语)
- [8. 从源码构建、测试与发布](#8-从源码构建测试与发布)
- [9. 常见问题（FAQ）](#9-常见问题faq)

---

## 1. 无服务端 P2P 发现、WoL 唤醒与可选零知识中继

- **零配置局域网发现**：通过 UDP `:21119`（IPv4 组播 `239.255.77.88` + 广播）与 mDNS 自动发现同网段在线宿主机，自动过滤本机回环信标并淘汰离线节点。
- **MAC 自动学习与 Wake-on-LAN**：局域网发现自动采集并持久化目标主机 MAC 地址，支持在设备列表与地址簿中一键向 UDP 端口 `9` / `7` 发送 102 字节魔术包远程唤醒休眠设备。
- **多路直连与 `iwr://` 竞速**：原生支持局域网 IP、Tailscale（`100.x.y.z`）、WireGuard 与 IPv6（`[fd7a:...]:21120`）；`iwr://connect?...` 深链支持 `addr` 与 `alt` 多候选地址并发竞速：
  ```text
  iwr://connect?addr=192.168.1.50:21120&alt=100.64.0.8:21120&fp=a1b2c3d4e5f60718&pwd=abc234&mode=control&vd=auto&privacy=1
  ```
- **TOFU 指纹钉扎与 60 秒 `AuthResume`**：握手阶段验证 `Ed25519` 16 位十六进制设备指纹，一旦不匹配立即触发 `fingerprint_mismatch` 熔断；断网或移动端切后台 **60 秒**内凭动态令牌无感续接，无需二次审批。
- **可选零知识盲转中继（`--relay`）**：跨严格 NAT 场景下可通过 `iwRemote --relay` 自建中继节点（默认 `:21121`），外层中继路由与内层 `X25519 + ChaCha20-Poly1305` 载荷完全隔离，中继节点零知识、无法窥探任何画面或按键。

---

## 2. 移动端桌面界面适配（Snug 协同 / Windows 内置）与硬件 H.264 流媒体

- **核心定位：解决移动端操作桌面端的页面与交互不适配问题**：传统远控只是把为大横屏与鼠标设计的电脑桌面直接缩小投到手机或平板上，导致上下黑边、多窗口层叠遮挡、文字细小难以点按、手滑易误拖，以及在微小任务栏里切软件的糟糕体验。开源工具 [`zephyr4123/snug`](https://github.com/zephyr4123/snug)（`brew install --cask snug`）在 macOS 上率先以「贴合手机/平板比例的单应用全屏 + 清晰字号 + App 资源库 + 原生触屏手势」解决了这一痛点——让在手机上使用 Claude Code、Cursor、终端或桌面浏览器像刷原生手机 App 一样顺手。**iwRemote 不仅在 macOS 上原生无缝适配 Snug，同时在 Windows 被控端直接内置了同款「类 Snug」单应用铺满舞台、应用控制台（App Console）、舒适字号缩放与触屏交互体验，免装额外伴侣软件且全程不打乱物理主屏布局。**
- **VideoToolbox H.264 与 WebCodecs 硬件解码**：macOS 被控端采用原生 VideoToolbox 硬件编码，通过视频通道（`CHAN_VIDEO = 0x03`）直推 `VIDEO_CODEC_H264`（`codec = 4`），控制端通过浏览器 WebCodecs 硬件解码渲染，并在不支持的环境中自动回退至自适应 JPEG 帧流，全程受 **2 帧在途 `video-ack` 背压**控制延迟。
- **Windows 内置「类 Snug」移动端界面重塑与 3 级 VDD 底层支撑**：
  1. **纯净无任务栏与「应用控制台（App Console）」**：`WindowsTaskbarGuard` 自动隐藏适配画面中的任务栏干扰；连入空舞台时自动唤起**应用控制台**，支持**「运行中 / 全部应用」双视图**、**拼音首字母检索**（如 `wx` / `zd`）、常用应用置顶、一键启动远端应用，或将主屏窗口无损调入并单应用铺满全屏（`snug-fit`，自动补偿 Win32 DWM 隐形阴影边框 `compensate_dwm_extended_frame`），配合底部 `SnugStageBar` 左右快速切窗，全程不打乱物理主屏原有窗口布局。
  2. **断开零痕迹归位与崩溃自愈**：会话结束或异常断连时，`WindowRestoreManager` 与 `WindowsTaskbarGuard` 原子级将调入的窗口撤回物理主屏原位、恢复任务栏并释放适配显示（带持久化状态标记，崩溃重启亦自动自愈恢复）。
  3. **Tier 1 · Parsec VDD & Virtual-Display-Driver（MTT VDD）**：支持通过 `SetupAPI` + `DeviceIoControl` 驱动 **Parsec VDD**，以及通过命名管道与配置同步驱动 **MTT `Virtual-Display-Driver`**（自动合并注入手机竖屏 `1080×1900` 舒适字号 / `1320×2322` 原生超清、平板 `4:3` 等专属比例与最佳 HiDPI 缩放），严格校验非物理主屏适配器后再调整分辨率。
  4. **Tier 2 · 外接虚拟副屏 & Tier 3 · 内置模拟驱动**：自动识别并切换外接虚拟显示器或 HDMI 欺骗器；通过 `--fake-vdd` / `IWR_FAKE_VDD=1` 为 CI 与跨平台 E2E 测试提供多屏生命周期模拟。
- **macOS `zephyr4123/snug` 协同与状态恢复**：与 [`zephyr4123/snug`](https://github.com/zephyr4123/snug) 自动配合，按**设备形态 → 分辨率 → 宽高比**锁定 `Snug iPad Pro` 或 `Snug 手机屏`，支持 **500 ms** 热插拔检测、断开时物理窗口几何还原（`WindowRestoreManager`），以及 FullscreenSpace / 锁屏 / 虚拟屏 ID 切换后的 Dock 自动隐藏状态恢复（详见 [macOS Snug 集成指南](snug-macos-integration.md)）。
- **Linux Wayland & X11 全栈对齐**：支持 Wayland 与 XRandR 多显示器枚举、PipeWire 音频采集/回放以及基于 `/dev/uinput` 与 XTest 的平滑输入注入。

---

## 3. 零暴露安全与锁屏穿透

- **断开自动锁屏与确定性撤除**：提供「每次断开自动锁屏」（默认）、「仅连入前已锁屏时恢复」与「关闭」三档策略；最后一条控制会话结束时严格按 **回收虚拟屏并恢复窗口 → 执行系统锁屏 (`ScreenLockController`) → 释放防窥遮罩** 原子执行，确保物理屏不闪现未锁屏画面。
- **0 ms 主动挂断与 5 秒异常掉线保底**：主控端前台关闭或退出时（`UIApplication.willTerminateNotification` / `pagehide` / `beforeunload`）同步发送加密 `hangup` 帧，触发宿主 **0 ms 即时锁屏**；非主动网络掉线则维持 **5 秒**宽限并持续保持隐私防窥遮罩，超时即执行零暴露锁屏（`AuthResume` 令牌仍保留 **60 秒**）。
- **物理屏防窥与紧急退出**：Windows 使用 `WDA_EXCLUDEFROMCAPTURE` + RawInput，macOS 使用 `NSWindowSharingNone` + `CGEventTap` 实现物理显示器全黑遮罩而不影响远端视频流；宿主机 **0.9 秒内连按 3 次 `Esc`（`TRIPLE_ESC_WINDOW_MS = 900`）、`Ctrl+Alt+Esc` 或连点 4 次鼠标**可立即紧急恢复本地显示。
- **跨平台锁屏状态穿透解锁**：
  - **Windows**：通过 `WTSSessionInfoEx` 检测 Winlogon 安全桌面，一键启用 `iwRemoteService` 系统服务穿透权限墙完成远程画面采集与解锁输入。
  - **macOS**：基于 CoreGraphics / IOKit 检测锁屏并安全注入解锁凭据（冷启动 FileVault 磁盘解密仍需本地完成）。
  - **Linux**：通过 `loginctl` 统一检测会话锁定状态并触发 `lock-session`。
- **本地生物识别凭证库与单次租约**：远端锁屏解锁实施 **3 次失败 + 30 秒冷却**限流；控制端本机凭证库仅在本地安全硬件（`Face ID` / `Touch ID` / `Windows Hello` / `DPAPI` / Android `BiometricPrompt` / WebAuthn + WebCrypto `AES-GCM`）保护下解封，UI 空闲期零明文常驻。同一连接内一次认证获得全会话租约（含 60 秒断网宽限），且默认开启 `requireAuthForSavedPassword` 连接密码本机门禁。

---

## 4. 移动端、iPad Pro 妙控键盘与 Apple Pencil 引擎

- **原生全屏与前台屏幕保活**：iOS 通过 `IwrBridgeViewController` + `IwrOrientationPlugin` 自动隐藏状态栏与 Home 指示条；iOS 与 Android 在活跃远控期间自动锁定屏幕常亮，退出或断开后确定性释放。
- **底部对称双胶囊变形 Dock 与双角不抬手扇形轮盘**：
  - **对称拇指双胶囊（`MobileViewerDock`）**：将左侧状态灵动岛与右侧快捷工具胶囊置于底部拇指对称热区，单侧展开时对侧自动收窄为鹅卵石微胶囊，点按远端舞台空白处自动收起；右侧胶囊横滑切换显示器触发 Safari 风格两段式触觉反馈（`32 px` `.rigid` 预备、`22 px` 以下取消回退轻震、松手确认），左/右胶囊上滑（`28 px` 预备）分别开关实时遥测 HUD 与控制中心面板。
  - **双角扇形轮盘（`MobileCornerRadialMenu`）与 `GhostClickGuard`**：在任一微胶囊上按住（`140 ms` `.light` 蓄力 → `320 ms` `.rigid` 绽放）不抬手拖入扇区即可盲选释放触发（松手位移 `< 26 px` 则驻留展开）——**左扇形**（半径 `136 px`）管理最多 **4 路并发驻留会话池**（`MAX_MOBILE_POOL_SLOTS = 4`，带实时缩略图与 RTT 预览卡）、在线主机快连及新建连接；**右 5 球轮盘**（半径 `146 px`）提供触控模式循环、剪贴板粘贴同步、无损 PNG 截图、音频静音开关及第 5 号智能槽位（按优先级自动切换远端解锁 / `> 1.05×` 缩放复位 / 系统防窥遮罩 / 显示桌面）。手势释放后激活 **`GhostClickGuard`**（`500 ms` 拦截窗口、起点/抬手点 `30 px` 半径捕获），彻底杜绝合成点击穿透误触远端桌面。
- **空虚拟屏召唤卡、舞台条切窗与可最小化锁屏胶囊**：
  - **空虚拟屏窗口召唤卡（`VirtualWindowSummonCard`）**：当活跃虚拟显示器上尚无非最小化窗口时（含 `400 ms` 稳定复核），舞台中央自动浮现召唤卡并列出最多 3 个主屏候选应用，支持一键调入并铺满当前虚拟屏，或直接展开完整窗口工作台。
  - **舞台底部切窗条（`SnugStageBar`）**：竖屏单应用舞台底部悬浮控制条支持左右横滑（`≥ 32 px`）循环秒切活跃窗口、上滑（`≥ 16 px`）或轻点唤起拼音首字母搜索应用控制台，以及一键无损截图（横屏/平板模式下自动收敛为侧边 `18 px` 右滑呼出手柄）。
  - **可最小化锁屏胶囊（`RemoteLockOverlay`）**：远端锁屏解锁面板支持按 `Esc` 或点击最小化收起为顶部无遮挡状态胶囊（`iwr-lock-pill`，未悬停时 `3.5 s` 自动隐去，支持一键唤醒屏幕、重新展开解锁或从左侧灵动岛锁标 / 右轮盘智能球重开）。
- **远端焦点感知软键盘与外设热插拔静默（`useAutoSoftKeyboard` / `useExternalPeripherals`）**：
  - **焦点感知自动唤起**：支持「自动弹起（`auto`）/ 提示胶囊（`pill`）/ 纯手动（`manual`）」三档策略；点按远端画面后 **`950 ms` 门控窗口**（`TAP_GATE_WINDOW_MS = 950`）内收到宿主 `TextInputFocusState`（可编辑态与归一化 `caretRect`）时自动弹起软键盘或浮现 `3.5 s` 轻量唤起胶囊（含移动端 Safari `260 ms` 焦点回退芯片），焦点离开输入框时经 `220 ms` 防抖自动收起（中文 IME 组合输入期间保持锁定不误收）。
  - **物理键鼠热插拔自动静默**：`useExternalPeripherals` 实时聚合原生外设通知（`iwr:peripheral-change`）、妙控键盘间接滚动（`iwr:indirect-scroll`）与精细指针媒体查询（`(any-pointer: fine) and (any-hover: hover)` / `pointerType === "mouse"`），接入物理键盘、鼠标或触控板时自动抑制软键盘误弹。
- **舞台防遮挡自动抬升（`useStageKeyboardPan`）与零黑边中文 IME 直传条（`SoftKeyboardBar`）**：
  - **舞台防遮挡自动抬升（Stage Auto-Lift）**：实时追踪系统软键盘与快捷条联合遮挡高度，当远端焦点 `caretRect` 或操作落点位于下半屏遮挡区（`screenY > visibleH - 36`）时，自动将远端舞台视口平滑上移至可视区约 `62%` 高度处，键盘收起后自动归零复位，并在键盘条右侧提供手动**抬升 / 复位**切换键。
  - **零黑边中文 IME 直传条**：配合 `KeyboardResize.None` 与原生 `--iwr-kb-inset` 高度追踪消除 iOS 键盘圆角白边，内置实时中文 IME 组合预览条、7-bit `CGKeyCode` 与 Unicode 文本直传、`Copy / Paste / Undo / SelectAll` 宏组合键（含剪贴板图片直粘）、`Esc / Tab / Del / 方向键 / Home / End / PgUp / PgDn / F1–F12` 及 `350 ms` 双击锁定粘滞修饰键（`Ctrl / Alt / Shift / Cmd|Win`）。
- **妙控键盘 & Apple Pencil 引擎（`createPenController`）**：开启 `UIApplicationSupportsIndirectInputEvents` 直接捕获双指间接滚动（`iwr:indirect-scroll`，`80 ms` 滚轮去重与玻璃屏滑动 `42 ms` 节流触觉反馈）；Apple Pencil（`pointerType === "pen"`）支持 `getCoalescedEvents` 高频采样与 `16 ms` 悬停追踪，完整透传**归一化笔压（`0..1`）、倾角（`tiltX / tiltY`，`-90°..90°`）、笔杆旋转（`twist`）、侧键与橡皮擦模式**，并与手掌/手指触摸严格隔离防误触。
- **Android Capacitor 7 六插件桥接**：通过 `patch-android.mjs` 自动注入 `IwrOrientation`、`IwrHaptics`、`IwrAudio`、`IwrLan`、`IwrSecureStore`、`IwrClipboard` 6 个 Kotlin 原生插件及 `iwr://` Deep Link 路由。

### 3 模式触控手势矩阵

| 手势 | 灵动惯性 (`Inertial`) | 触控板 (`Touchpad`) | 直触透传 (`Direct`) |
|---|---|---|---|
| **单指轻点 / 双击** | 定位并左键单击 / 锚定双击（`300 ms`） | 相对光标左键单击 / 双击 | 1:1 绝对坐标左键单击 / 双击 |
| **单指滑动** | 惯性滚轮滚动（带触觉衰减） | 相对指针移动（`1.5×` 加速） | 1:1 绝对坐标按住拖移（适配 Snug） |
| **单指停顿拖移 / 长按** | `350 ms` 移动拖拽 / `500 ms` 右键 | `500 ms` 移动左键拖拽 | `500 ms` 长按触发该点右键 |
| **双指轻点** | 右键单击 | 右键单击 | 右键单击 |
| **双指平移** | 双指惯性滚轮（放大或键盘抬升时平移视口） | 双指惯性滚轮（放大时平移视口） | 双指惯性滚轮（放大或键盘抬升时平移视口） |
| **双指捏合** | 画面锚点缩放（最高 `5×`） | 画面锚点缩放（最高 `5×`） | 画面锚点缩放（最高 `5×`） |
| **三指上滑 / 滑动** | 三指快上滑（`≥ 38 px`）呼出窗口工作台 | 三指快上滑呼出工作台；其余方向 `360°` 框选与窗口拖移 | 三指快上滑（`≥ 38 px`）呼出窗口工作台 |

---

## 5. 开发者工作台与自更新

- **多标签页远程 PTY 终端**：基于 `@xterm/xterm` + `@xterm/addon-fit`，内置离线 `Symbols Nerd Font Mono`（`10,624` 个字形，许可证见 [`packages/ui/src/viewer/terminal/fonts/LICENSE.txt`](../packages/ui/src/viewer/terminal/fonts/LICENSE.txt)），零 CDN 依赖，完美渲染 Starship / Oh My Zsh / Neovim / tmux 图标。
- **双向 PNG 剪贴板（`CHAN_CLIPBOARD_IMAGE`）**：打通 iOS `UIPasteboard`、Android、Web 与桌面端之间的双向 PNG 图片剪贴板传输与安全注入粘贴。
- **文件夹递归上传与流式 STORE ZIP**：支持多文件/文件夹递归上传、服务端零内存膨胀流式 STORE ZIP 打包下载、基于字节偏移的断点续传及 `name (1).ext` 自动防覆盖重命名。
- **窗口工作台与无损截图**：枚举远端应用窗口并一键聚焦、最大化、左右半屏分屏或最小化；支持抓取远端原始分辨率无损 PNG 截图（`0x05` 通道）。
- **Ed25519 + SHA-256 应用内自更新器**：内置 GitHub Release 版本检测、SHA-256 与 Ed25519 签名双重核验，以及跨平台原子替换自重启升级。

---

## 6. 无头宿主机 CLI 参数与网络端口

`iwRemote` 单一二进制文件同时内置无头被控端（`--headless-host`）与零知识盲转中继（`--relay`）模式，适合云服务器、HomeLab 或无显示器工作站部署：

```bash
# 1. 启动无头被控宿主机（可选独立数据目录与状态 JSON 输出）
iwRemote --headless-host --port 21120 --data-dir /var/lib/iwremote --status-file /run/iwremote/status.json

# 2. 启动零知识盲转 E2EE 中继节点（可选访问令牌鉴权）
iwRemote --relay --port 21121 --relay-token "your-secret-relay-token"
```

| 命令行参数 / 网络端口 | 默认值 / 格式 | 作用与协议说明 |
|---|---|---|
| `--headless-host` | — | 以无界面 CLI 宿主机守护模式运行，不创建桌面 GUI 窗口 |
| `--port <u16>` | `21120` / `21121` | 覆盖直连宿主机或中继服务监听端口（`0` 表示由 OS 分配临时端口） |
| `--data-dir <path>` | 系统应用目录 | 指定持久化的主机 `Ed25519` 身份密钥、配置与地址簿目录 |
| `--status-file <path>` | — | 就绪后原子写入 `{ port, fingerprint, tempPassword, addrs }` JSON |
| `--relay` | — | 启动零知识盲转 E2EE 中继模式（仅转发加密密文帧） |
| `--relay-token <token>` | 可选 | 限制仅持有匹配令牌的宿主机向该中继注册 |
| `21119/udp` | 组播 `239.255.77.88` | 局域网无配置自动发现与在线信标应答 |
| `21120/tcp` | `HTTP + WebSocket` | `/healthz` 探针与 `/iwr-direct` 加密 P2P 会话主端口 |
| `21121/tcp` | `WebSocket` | 零知识盲转 E2EE 中继默认监听端口 |
| `9 & 7/udp` | 魔术包广播 | Wake-on-LAN 远程唤醒目标主机标准端口 |

> [!TIP]
> 完整测试夹具标志（如 `--fake-vdd`、`--fake-capture`、`--fake-windows`、`--fake-input-log`、`--auto-accept`）说明请查阅 [Testing Guide](testing.md)。

---

## 7. 安全架构与密码学原语

> [!IMPORTANT]
> **零遥测 · 零云端账号 · 零静默明文缓存**：iwRemote 不采集任何遥测数据，不设任何中心账号体系；所有远端系统解锁密码与已保存连接密码均绑定远端 16 位设备指纹，在 UI 空闲状态下永不读取明文。详细信息与漏洞披露政策请见 [SECURITY.md](../SECURITY.md)。

| 安全机制 / 原语 | 具体实现 | 安全保证 |
|---|---|---|
| **密钥交换与身份认证** | `X25519` 临时 ECDH + `Ed25519` 身份签名 + `HMAC-SHA256` 密钥派生 | 每次会话独立前向安全密钥；`fp` 不匹配立即在发密码前中止（`fingerprint_mismatch`） |
| **帧级传输加密** | RFC 8439 `ChaCha20-Poly1305` AEAD（`aad = seq_be_8B`） | 严格单调递增序号防重放、防篡改，覆盖视频、输入、文件、剪贴板与终端全通道 |
| **口令派生与防爆破** | `PBKDF2-HMAC-SHA256`（100,000 轮） + 宿主单会话/全局锁定阈值 | 单控制端失败锁定保护 + 系统解锁 3 次失败后强制 30 秒冷却 |
| **本机生物识别门禁** | Keychain + `LAContext` / `Windows Hello` / `DPAPI` / `BiometricPrompt` / WebAuthn | 未通过本机验证绝不读取明文密码，亦不消耗远端解锁尝试次数 |
| **零暴露撤除与防窥** | `WDA_EXCLUDEFROMCAPTURE` / `NSWindowSharingNone` + 原子锁屏撤除链 | 断连/强杀优先回收虚拟屏并锁屏，最后撤除防窥黑屏，杜绝物理屏幕内容闪现 |
| **文件与更新校验** | 路径沙盒校验（拦截 `../` 越界）+ `SHA256SUMS.txt` / `.sig` Ed25519 校验 | 上传自动防覆盖重命名，自更新前双重验证发布签名完整性 |

---

## 8. 从源码构建、测试与发布

更多开发环境细节、Rust/TS 编码规范与 PR 检查清单请参阅 [CONTRIBUTING.md](../CONTRIBUTING.md)。

### 环境要求

- **Rust** ≥ 1.85（`stable` 工具链；Windows 支持 `x86_64-pc-windows-msvc` 与 `x86_64-pc-windows-gnu`）
- **Node.js** ≥ 22（推荐 Node 24）+ **pnpm** 12
- **Linux 桌面构建依赖**（Ubuntu / Debian）：
  ```bash
  sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev libx11-dev libxtst-dev
  ```

### 全栈构建与测试命令

```bash
# 1. 安装前端与移动端工作区依赖
pnpm install

# 2. TypeScript 类型检查与全部单元测试
pnpm typecheck
pnpm test
pnpm --filter @iwr/mobile test

# 3. 构建前端资源（编译 iwr-desktop 前需先构建 @iwr/web）
pnpm --filter @iwr/web build
pnpm --filter @iwr/mobile build

# 4. Rust 全工作区编译检查、单元测试与 Release 构建
cargo check --workspace
cargo test --workspace
cargo build --release -p iwr-desktop

# 5. 运行 Playwright 真机直连 E2E 与 7 视口布局审计
pnpm e2e
```

### 移动端构建（Android APK & iOS IPA）

```bash
# Android Release APK（含 Capacitor 7 六插件自动注入）
pnpm install
pnpm --filter @iwr/mobile build
pnpm --filter @iwr/mobile add:android
pnpm --filter @iwr/mobile sync:android
pnpm --filter @iwr/mobile patch:android
cd apps/mobile/android && ./gradlew assembleRelease

# iOS / iPadOS Xcode 工程生成（需 macOS + Xcode）
pnpm install
pnpm --filter @iwr/mobile build
pnpm --filter @iwr/mobile add:ios
pnpm --filter @iwr/mobile sync:ios
pnpm --filter @iwr/mobile open:ios
```

### 本地打包与 GitHub Actions CI/CD 发布矩阵

- **本地平台打包**：
  - macOS `.app` / `.dmg`：[`scripts/package-macos.mjs`](../scripts/package-macos.mjs)（`node scripts/package-macos.mjs --bin target/release/iwRemote --arch arm64 --out-dir dist-release`）
  - Linux `.deb` / `.tar.gz`：[`scripts/package-linux.mjs`](../scripts/package-linux.mjs)（`node scripts/package-linux.mjs --bin target/release/iwRemote --arch x64 --out-dir dist-release`）
- **GitHub Actions 混合 / 全云端发布**：通过 [`scripts/release-hybrid.mjs`](../scripts/release-hybrid.mjs) 可在本地构建 macOS arm64 与 Web 产物后协调 GitHub Actions 补全其余平台，或直接以 `--cloud-only` 触发全平台云端构建并自动聚合生成 `SHA256SUMS.txt`（及可选 `Ed25519` 签名 `SHA256SUMS.txt.sig`）：
  ```bash
  node scripts/release-hybrid.mjs --tag v3.1.1
  node scripts/release-hybrid.mjs --tag v3.1.1 --cloud-only
  ```
- **GitHub Actions 工作流矩阵**：
  - [`.github/workflows/ci.yml`](../.github/workflows/ci.yml)：在 `push`（`main`）、`pull_request` 与 `workflow_dispatch` 自动运行三端校验（`Frontend, Rust & Linux E2E`、`Windows Check`、`macOS Check`）。
  - [`.github/workflows/release.yml`](../.github/workflows/release.yml)：监听 `v*` 版本标签推送及 `workflow_dispatch`（支持 `force_rebuild` 强制重打）并行构建 macOS（`arm64` & `x64`）、iOS（未签名 `.ipa`）、Windows x64、Android（`.apk`）、Linux x64 与 Web 静态包，并自动生成 `SHA256SUMS.txt`（及可选 `.sig`）发布至 GitHub Release。

---

## 9. 常见问题（FAQ）

<details>
<summary><b>1. macOS 提示“无法打开”或重更新后屏幕录制权限失效怎么办？</b></summary>

1. 若下载自 GitHub Release 且未经过公证，先在终端清除隔离属性：`xattr -cr /Applications/iwRemote.app`。
2. 请使用 [`scripts/package-macos.mjs`](../scripts/package-macos.mjs) 生成的持久化自签名证书（`iwRemote Code Signing`）或官方发行包，确保应用更新后 macOS TCC 数据库仍保留**屏幕录制**与**辅助功能**授权记录。

</details>

<details>
<summary><b>2. Windows 锁屏或 UAC 弹窗时画面黑屏/无法远程解锁？</b></summary>

普通用户态进程无法跨会话捕获 `Winlogon` 安全桌面。请以管理员权限在桌面端「设置 → 高级选项 → 安全与锁屏」点击启用 **`iwRemoteService`**（或执行 `iwRemote.exe --install-service`），服务将通过命名管道安全中转安全桌面画面与解锁按键。

</details>

<details>
<summary><b>3. 跨公网连接时应该选择 Tailscale 还是自建 <code>--relay</code>？</b></summary>

- **优先推荐 Tailscale / WireGuard / IPv6 直连**：延迟最低、不经过第三方流量转发，且配合 `iwr://` 的 `addr` + `alt` 竞速可在回局域网时自动切回千兆内网。
- **使用 `--relay`**：适合临时向未安装 VPN 的移动设备或严格对称型 NAT 环境提供连接，只需一台低配 VPS 运行 `iwRemote --relay --port 21121`，全程端到端加密。

</details>

<details>
<summary><b>4. 为什么 iOS 提供的是未签名 <code>.ipa</code> 而 Android 可以直接安装 <code>.apk</code>？</b></summary>

Apple 限制非越狱设备安装未通过个人或开发者证书签名的应用，因此仓库发布标准未签名包 `iwRemote-ios-unsigned.ipa`，供用户使用 [AltStore](https://altstore.io/) / [Sideloadly](https://sideloadly.io/)（个人免费 Apple ID 即可）或自有 Xcode 账号重签；Android 则提供完整签名对齐的 `iwRemote-android.apk`，下载即可安装。

</details>

<details>
<summary><b>5. 在 macOS 上使用 iPad / iPhone 虚拟屏自适应时为何建议安装 <code>zephyr4123/snug</code>？</b></summary>

macOS 系统本身不公开面向非特权应用的虚拟显示器创建开关；配合第三方开源工具 [`zephyr4123/snug`](https://github.com/zephyr4123/snug) 后，`iwRemote` 会自动通过 `snug-observation.json` 与 `CGEventSource` PID 归因协同，自动为 iPad Pro / iPhone 匹配无黑边虚拟副屏并支持 1:1 直触操作。

</details>

---

## 相关文档

- [通信协议规范 (`docs/protocol.md`)](protocol.md)
- [macOS Snug 协同集成指南 (`docs/snug-macos-integration.md`)](snug-macos-integration.md)
- [UI 设计系统 (`docs/design-system.md`)](design-system.md)
- [全栈测试与 E2E 指南 (`docs/testing.md`)](testing.md)
- [开源许可 (`LICENSE`)](../LICENSE)
