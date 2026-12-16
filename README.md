<div align="center">

<img src="apps/web/public/favicon.svg" width="80" height="80" alt="iwRemote Blinky Logo" />

# iwRemote

**零中心服务端 · 端到端加密 · 让手机与平板像原生 App 一样操控电脑的跨平台 P2P 远程桌面**

*Serverless-First, End-to-End Encrypted Direct P2P Remote Desktop — Mobile-Native Desktop UX (macOS Snug & Built-In Windows) & PTY Terminal*

<p>
  <a href="https://github.com/Weiney/iwRemote/releases"><img src="https://img.shields.io/badge/release-v3.1.2-059669?style=flat-square" alt="Release v3.1.2" /></a>
  <a href="https://github.com/Weiney/iwRemote/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Weiney/iwRemote/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-18181b?style=flat-square" alt="License MIT" /></a>
  <a href="#架构与文档"><img src="https://img.shields.io/badge/Engine-Rust%20%2B%20TypeScript-18181b?style=flat-square" alt="Engine Rust + TypeScript" /></a>
  <a href="SECURITY.md"><img src="https://img.shields.io/badge/E2EE-X25519%20%C2%B7%20ChaCha20--Poly1305-059669?style=flat-square" alt="E2EE X25519 ChaCha20-Poly1305" /></a>
  <a href="#下载与平台支持"><img src="https://img.shields.io/badge/Platforms-Win%20%C2%B7%20macOS%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20%C2%B7%20Web-334155?style=flat-square" alt="Supported Platforms" /></a>
</p>

<p>
  🌐 <b>简体中文</b> &nbsp;·&nbsp; <a href="README.en.md">English</a>
</p>

<p>
  <a href="#功能演示">功能演示</a> &nbsp;·&nbsp;
  <a href="#移动端适配与-snug-体验">移动端适配 (Snug)</a> &nbsp;·&nbsp;
  <a href="#核心特性">核心特性</a> &nbsp;·&nbsp;
  <a href="#移动端远控桌面交互">移动端交互</a> &nbsp;·&nbsp;
  <a href="#下载与平台支持">下载安装</a> &nbsp;·&nbsp;
  <a href="#快速上手">快速上手</a> &nbsp;·&nbsp;
  <a href="#架构与文档">架构与文档</a>
</p>

</div>

**iwRemote** 基于原生 **Rust 多 Crate 引擎**（`tao` + `wry` OS WebView）与 **TypeScript / React 19 / Capacitor 7** 构建，彻底省去中心账号墙与云端信令服务，让连接路径、临时口令与端到端密钥始终掌握在你的设备本地。针对**「手机 / 平板远控电脑时桌面界面水土不服」**的痛点，**iwRemote 在 macOS 上原生无缝适配 [`snug`](https://github.com/zephyr4123/snug)，并在 Windows 被控端直接内置了同款「类 Snug」移动端界面与交互适配体验**——告别横屏黑边、满屏小字与搓虚拟鼠标，让电脑软件在手机与平板上获得如原生 App 般的单页铺满、应用面板秒切与直觉触屏体验。

## 功能演示

<table>
  <tr>
    <th width="72%" align="center">🖥️ 桌面端 · Desktop</th>
    <th width="28%" align="center">📱 移动端 · iOS &amp; Android</th>
  </tr>
  <tr>
    <td align="center" valign="middle">
      <img src="docs/assets/demo-desktop.gif" alt="iwRemote 桌面端明亮模式功能演示" width="100%" />
    </td>
    <td align="center" valign="middle">
      <img src="docs/assets/demo-mobile.gif" alt="iwRemote 移动端明亮模式功能演示" width="100%" />
    </td>
  </tr>
  <tr>
    <td align="center"><sub>Paper Stone 首页与 <code>iwr://</code> 二维码 · WoL 设备管理 · 日光桌面直连 · 实时遥测 HUD · 文件传输与 PTY 终端</sub></td>
    <td align="center"><sub><code>iwr://</code> 深链直连 · 桌面软件单页自适应铺满 · 应用控制台秒切 · 双胶囊与 5 球轮盘 · 中文直传条</sub></td>
  </tr>
</table>

## 移动端适配与 Snug 体验

> **为什么手机远控电脑总是「连得上，却用着难受」？**
> 传统远控只是把为大横屏与鼠标设计的桌面原样缩小投到手机上——上下大块黑边、多窗口层层叠叠、文字细小点不准、单指一滑就误拖窗口或误选文字，切个软件还得去缩成蚂蚁大的任务栏里点。
> **[`zephyr4123/snug`](https://github.com/zephyr4123/snug)**（可通过 `brew install --cask snug` 安装）是 macOS 社区广受欢迎的开源远控界面与触控适配工具，核心就是**解决移动端操控桌面端的页面不适配问题**——把杂乱的桌面重塑为**贴合手机/平板比例的单应用全屏页面**、放大可读字号，并配上类似手机主屏的 **App 资源库**与直觉**触屏滚动/点按手势**，在手机上用 Claude Code、Cursor、终端或浏览器就像刷原生手机 App 一样顺手。**iwRemote 不仅在 macOS 上开箱即用适配 Snug，还在 Windows 上直接内置了这套移动端适配体验。**

<table>
  <tr>
    <td width="50%" valign="top">
      <b>🍎 macOS · 原生无缝适配 Snug（开箱即连）</b><br/>
      <sub>
        • <b>免折腾即连即用</b>：被控 Mac 安装 <a href="https://github.com/zephyr4123/snug">Snug</a> 后，iwRemote 连入及旋转手机时自动同步屏幕尺寸并进入适配视图，无需像其他远控那样手动翻找屏幕编号、切换绝对鼠标或收起虚拟光标（技术细节见 <a href="docs/snug-macos-integration.md">macOS Snug 集成文档</a>）。<br/>
        • <b>单应用贴合屏幕 + 原生触屏手势</b>：所选电脑软件自动按手机竖屏或 iPad 比例清晰铺满；移动端自动启用 <b>1:1 触屏直触</b>，点按、滑动滚屏与长按右键完全贴合手机操作直觉。<br/>
        • <b>断开即恢复原桌面</b>：远控期间不打乱 Mac 原有窗口布局，挂断后自动还原如初。
      </sub>
    </td>
    <td width="50%" valign="top">
      <b>🪟 Windows · 内置「类 Snug」移动端界面适配（免装额外伴侣）</b><br/>
      <sub>
        <i>Snug 官方仅支持 macOS；iwRemote 在 Windows 被控端直接原生内置了同款移动端界面与交互重塑方案：</i><br/>
        • <b>桌面窗口变「手机全屏页」</b>：自动按手机竖屏或平板比例重排画面、提供<b>「舒适字号 / 原生超清」</b>两档清晰度并收起任务栏干扰，彻底告别横屏黑边、小字眯眼与多窗口遮挡（支持任意带最小宽度的桌面软件完整等比呈现）。<br/>
        • <b>手机式「应用控制台」秒开秒切</b>：连入即呈现清晰的<b>运行中窗口与全部应用图标面板</b>，支持常用置顶与<b>拼音首字母搜索</b>（如输 <code>wx</code> / <code>zd</code> 秒开电脑软件），点选即单应用铺满全屏，底部轻划即可左右切换软件，无需再去眯眼点 Windows 开始菜单和任务栏。<br/>
        • <b>顺手触屏输入 + 挂断无痕归位</b>：配合单指惯性滚屏 / 1:1 直触手势与零黑边中文输入条，单手即可顺畅写代码、看文档、回消息；使用全程不影响电脑主屏排布，断开后所有窗口自动归回原位。
      </sub>
    </td>
  </tr>
</table>

## 核心特性

<table>
  <tr>
    <td width="50%" valign="top">
      <b>无服务端 P2P 与零知识中继</b><br/>
      <sub>UDP <code>:21119</code> / mDNS 局域网发现、MAC 自动学习与 Wake-on-LAN 唤醒、<code>iwr://</code> 多路地址竞速，并支持自建 <code>--relay</code>（<code>:21121</code>）盲转穿透。</sub>
    </td>
    <td width="50%" valign="top">
      <b>全链路端到端加密（E2EE）</b><br/>
      <sub><code>X25519</code> 临时密钥协商 + <code>Ed25519</code> 16 位指纹钉扎（<code>fingerprint_mismatch</code> 熔断）+ <code>ChaCha20-Poly1305</code> AEAD 帧加密与 60s <code>AuthResume</code> 续连。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <b>移动端界面适配（Snug 生态 &amp; Windows 内置）</b><br/>
      <sub>针对手机/平板远控痛点，实现单应用贴合屏幕铺满、舒适字号、手机式应用控制台拼音秒搜与底部快切、直觉触屏手势及断开窗口自动归位；协同 VideoToolbox H.264 + WebCodecs 硬解与 Linux Wayland/X11。</sub>
    </td>
    <td width="50%" valign="top">
      <b>零暴露锁屏与系统防窥遮罩</b><br/>
      <sub><code>hangup</code> 0 ms / 异常掉线 5 s 原子锁屏，覆盖系统级防窥黑屏（<code>0.9s</code> 内 3 次 <code>Esc</code> 紧急退出），支持 <code>iwRemoteService</code> Winlogon 安全桌面穿透解锁。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <b>本机生物识别凭证门禁</b><br/>
      <sub><code>Face ID</code> / <code>Touch ID</code> / <code>Windows Hello</code> 协同 <code>DPAPI</code> / Keychain / <code>BiometricPrompt</code> / WebAuthn 守护已存密码，空闲 UI 零明文密钥常驻。</sub>
    </td>
    <td width="50%" valign="top">
      <b>移动端单手操控与平板外设透传</b><br/>
      <sub>拇指区双胶囊与扇形轮盘、3 模式触控引擎、焦点感知软键盘与防遮挡自动抬升，以及 iPad 妙控键盘与 Apple Pencil 原生透传（详见 <a href="#移动端远控桌面交互">移动端交互</a>）。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <b>开发者工作台与流式传输</b><br/>
      <sub>多标签 PTY 终端（内置离线 <code>Symbols Nerd Font Mono</code>）、双向 PNG 剪贴板、文件夹递归上传、流式 STORE ZIP 下载、窗口工作台（单应用铺满与快切）与无损截图。</sub>
    </td>
    <td width="50%" valign="top">
      <b>轻量单文件与 Ed25519 自更新</b><br/>
      <sub>桌面端基于原生 OS WebView 构建仅 ~12–14 MB，内置 GitHub Release 检查与 <code>SHA256SUMS</code> + Ed25519 双重校验自动升级；完整细节见 <a href="docs/features.md">完整特性文档</a>。</sub>
    </td>
  </tr>
</table>

## 移动端远控桌面交互

在「桌面单应用铺满屏幕」之上，iwRemote 针对小屏单手盲操、软键盘遮挡与平板外设重做了整套输入交互链路：

<table>
  <tr>
    <td width="50%" valign="top">
      <b>单手拇指热区：对称双胶囊变形 Dock 与不抬手扇形轮盘</b><br/>
      <sub>底部左/右拇指双胶囊联动（展开一侧时对侧自动收窄为鹅卵石微胶囊，内置 <code>Ghost-Click Guard</code> 防幽灵误触）；右侧胶囊横滑触发两段式触觉盲切显示器（<code>.rigid</code> 预备 / 回退取消 / <code>.medium</code> 确认）；长按不抬手划出双角扇形轮盘——<b>左扇形</b>秒切最多 4 路驻留会话与在线主机，<b>右 5 球轮盘</b>一键切换触控模式、剪贴板同步、无损 PNG 截图、音频静音及防窥遮罩 / 缩放复位 / 显示桌面；远端锁屏浮层支持收起为顶部无遮挡胶囊。</sub>
    </td>
    <td width="50%" valign="top">
      <b>3 模式触控引擎与窗口瞬时调度</b><br/>
      <sub>一键切换<b>灵动惯性（Inertial）</b>（直点 + 触觉衰减惯性滚屏）、<b>触控板（Touchpad）</b>（<code>1.5×</code> 相对光标微操与三指全向框选拖拽）与<b>直触透传（Direct）</b>（<code>1:1</code> 绝对坐标点按拖移）；全模式支持双指轻点右键与最高 <code>5×</code> 锚点捏合缩放。空虚拟屏自动浮现<b>窗口召唤卡</b>将宿主应用一键调入手机屏，配合三指上滑呼出拼音搜索工作台及底部舞台条横滑秒切活跃窗口。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <b>远端焦点感知软键盘与舞台防遮挡自动抬升</b><br/>
      <sub>点按远端可编辑输入框时自动感知焦点弹起软键盘（或浮现轻量提示胶囊），并在检测到物理键盘或鼠标/触控板接入时自动静默；当输入光标位于下半屏遮挡区时，<b>舞台自动抬升（Stage Auto-Lift）</b>将远端视口平滑上移至键盘上方并在收起时无痕复位；搭配零黑边中文 IME 组合输入条、<code>Esc / Tab / Del / 方向键 / F1–F12</code> 与双击锁定粘滞修饰键（<code>Ctrl / Alt / Cmd / Shift</code>）。</sub>
    </td>
    <td width="50%" valign="top">
      <b>iPad Pro / 平板桌面级外设原生透传</b><br/>
      <sub>原生沉浸全屏（自动隐藏状态栏与 Home 指示条）及活跃远控防休眠常亮，支持外接键鼠热插拔实时识别；<b>妙控键盘（Magic Keyboard）</b>支持双指触控板间接滚动（<code>UIApplicationSupportsIndirectInputEvents</code> + 节流触觉反馈）；<b>Apple Pencil</b> 原生透传压感、倾角（Tilt）、侧键与橡皮擦状态，并与手掌/手指触摸严格隔离防误触。</sub>
    </td>
  </tr>
</table>

| 触控区域 / 手势 | 响应动作 | 交互细节 |
|---|---|---|
| **底部双胶囊 · 长按不抬手划入** | 展开左 / 右角落扇形轮盘 | `320 ms` 绽放：左轮盘切 4 路驻留会话/主机；右 5 球轮盘盲操触控模式、粘贴、截图、静音与防窥/复位 |
| **右侧胶囊横滑 / 双胶囊上滑** | 盲切显示器 / 呼出遥测与控制中心 | 右胶囊横滑 `32 px` 两段式触觉切屏；左/右胶囊上滑分别开关实时遥测 HUD 与控制中心面板 |
| **舞台单指点按与滑动** | 按当前触控模式驱动远端输入 | **惯性**（直点 + 触觉衰减滚屏 / `350 ms` 拖拽）· **触控板**（`1.5×` 相对指针）· **直触**（`1:1` 绝对拖移） |
| **舞台双指轻点 / 捏合 / 平移** | 右键单击 / 最高 `5×` 缩放 / 滚屏平移 | 双指轻点触发右键；双指捏合局部锚点缩放（`5×`）；放大或软键盘抬升时双指平移视口 |
| **舞台三指上滑 / 底部舞台条横滑** | 呼出窗口工作台 / 秒切活跃窗口 | 三指上滑呼出拼音搜索工作台（触控板模式三指平移为 `360°` 框选拖移）；舞台条横滑循环切窗 |
| **轻点远端输入框 / 接入外设** | 自动弹起软键盘并抬升舞台 / 外设直通 | `950 ms` 焦点门控弹键盘 + 下半屏光标防遮挡抬升；接入物理键鼠或 Apple Pencil 自动静默软键盘 |

> 完整 3 模式触控矩阵、胶囊手势阈值与外设桥接机制请参阅 **[完整特性参考 · 第 4 节](docs/features.md#4-移动端ipad-pro-妙控键盘与-apple-pencil-引擎)**。

## 下载与平台支持

所有正式发行包与 `SHA256SUMS.txt` 均发布于 [GitHub Releases](https://github.com/Weiney/iwRemote/releases)：

| 平台 | 角色 | 产物 (`v3.1.2`) | 体积 | 核心系统能力 |
|---|---|---|---|---|
| **Windows x64** | 被控 + 主控 | `iwRemote-windows-x64.exe` / `-portable.zip` | ~14 MB / ~5.5 MB | WebView2、内置类 Snug 移动端界面适配与应用控制台、`iwRemoteService` Winlogon 解锁、`Windows Hello` / `DPAPI` |
| **macOS** (`arm64` / `x64`) | 被控 + 主控 | `iwRemote-macos-{arm64,x64}.dmg` / `.app.zip` | ~12 MB / ~5.7 MB | VideoToolbox H.264、`zephyr4123/snug` 协同、`NSWindowSharingNone` 防窥、`Touch ID` 凭证库 |
| **Linux x64** | 被控 + 主控 | `iwRemote-linux-x64.deb` / `.tar.gz` | ~12 MB | Wayland & X11（XRandR）采集、`uinput` / XTest 输入、PipeWire 音频、`loginctl` 锁屏 |
| **iOS / iPadOS** | 主控端 | `iwRemote-ios-unsigned.ipa` | ~2.3 MB | 原生全屏、妙控键盘间接滚动、Apple Pencil 压感/倾角、`Face ID` / Keychain 凭证库 |
| **Android** | 主控端 | `iwRemote-android.apk` | ~4.8 MB | Capacitor 7 + 6 个 Kotlin 原生插件（方向/震动/音频/LAN/`BiometricPrompt`/图片剪贴板） |
| **Web 浏览器** | 主控端 | `iwRemote-web.zip` | ~1.6 MB | 零安装浏览器直连（`WebCodecs` + `WebCrypto AES-GCM` + `WebAuthn`），支持静态托管 |

> [!NOTE]
> 桌面端复用系统原生 WebView（`tao` + `wry`），单二进制仅 **12–14 MB**（压缩包 **2.3–5.7 MB**），无需捆绑 Electron 或 Chromium 运行时。

## 快速上手

### 1. 桌面与移动端两步直连

1. **启动被控主机**：从 [GitHub Releases](https://github.com/Weiney/iwRemote/releases) 下载桌面程序运行；首页将自动生成设备指纹与临时连接口令。
2. **发起加密直连**：桌面 / Web 端可在首页「局域网在线设备」一键直连（离线设备支持 WoL 唤醒）或输入 `IP:21120`；iOS / Android 端点击「分享链接」扫码即可识别 `iwr://connect?...` 并完成多地址竞速与指纹核验。

> [!TIP]
> **系统权限提示**：macOS 首次打开未公证包可执行 `xattr -cr /Applications/iwRemote.app`，并在「隐私与安全性」授予**屏幕录制**与**辅助功能**权限；Windows 如需远程解锁 Winlogon / UAC 安全桌面，可在「设置 → 高级选项 → 安全与锁屏」一键启用 **`iwRemoteService`**。

### 2. 无头守护与零知识盲转中继

```bash
# 无头被控宿主机（CLI 守护模式，不创建 GUI 窗口）
iwRemote --headless-host --port 21120 --data-dir /var/lib/iwremote --status-file /run/iwremote/status.json

# 自建零知识盲转 E2EE 中继节点（仅转发密文帧，支持可选访问令牌）
iwRemote --relay --port 21121 --relay-token "your-secret-relay-token"
```

### 3. 从源码构建

需 **Rust** ≥ 1.85、**Node.js** ≥ 22 与 **pnpm** 12（Linux 系统依赖与 Capacitor 原生打包步骤详见 [CONTRIBUTING.md](CONTRIBUTING.md)）：

```bash
pnpm install
pnpm --filter @iwr/web build
cargo build --release -p iwr-desktop
cargo test --workspace
pnpm typecheck && pnpm test
pnpm e2e
```

## 架构与文档

```text
iwRemote/
├── crates/
│   ├── iwr-protocol/   # v3 二进制帧编解码、X25519 / Ed25519 / ChaCha20-Poly1305、AuthResume 与 iwr://
│   ├── iwr-lan/        # IPv4/IPv6/VPN 网卡枚举、UDP :21119 广播/组播、mDNS 发现与 Wake-on-LAN
│   ├── iwr-capture/    # 跨平台音视频采集（Win32 DXGI/WGC、macOS VideoToolbox/SCK、Linux Wayland/X11/PipeWire）
│   ├── iwr-input/      # 跨平台键鼠与触控笔注入（SendInput、CGEvent/Pencil、uinput/XTest）与防卡键追踪
│   ├── iwr-host/       # :21120 宿主机、:21121 盲转中继、VDD/Snug、防窥屏、锁屏穿透、工作台与 PTY/文件
│   └── iwr-desktop/    # tao + wry 原生桌面壳、托盘、iwRemoteService 管理、生物识别鉴权与 Ed25519 自更新
├── packages/
│   ├── protocol/       # @iwr/protocol：与 Rust 字节级对齐的协议常量、类型守卫与纯 TS 密码学
│   ├── core/           # @iwr/core：DirectControllerPeer、多地址竞速、2 帧流控、断点传输与凭证库
│   └── ui/             # @iwr/ui：React 19 界面、WebCodecs/Canvas 舞台、触控与 Pencil 引擎、多标签 PTY 终端
├── apps/
│   ├── web/            # @iwr/web：桌面内嵌控制端与独立零安装浏览器客户端
│   └── mobile/         # @iwr/mobile：Capacitor 7 iOS/iPadOS 与 Android 原生壳及 6 个插件桥接
├── e2e/                # Playwright 真机二进制直连 P2P 测试与 7 视口零溢出审计
└── docs/               # 完整特性参考、线协议规范、Snug 集成、Paper & Pebble 设计系统与测试指南
```

| 技术文档 | 社区与治理 |
|---|---|
| [完整特性与 CLI 参考 (`docs/features.md`)](docs/features.md) — 手势矩阵、CLI 参数与 FAQ | [贡献指南 (`CONTRIBUTING.md`)](CONTRIBUTING.md) — 开发环境、构建与提交流程 |
| [通信协议规范 (`docs/protocol.md`)](docs/protocol.md) — v3 二进制帧与 E2EE 握手 | [安全政策 (`SECURITY.md`)](SECURITY.md) — 加密原语审计与漏洞披露通道 |
| [macOS Snug 协同集成 (`docs/snug-macos-integration.md`)](docs/snug-macos-integration.md) — `CGEventSource` 归因与 Schema | [行为准则 (`CODE_OF_CONDUCT.md`)](CODE_OF_CONDUCT.md) — 开源社区协作规范 |
| [UI 设计系统 (`docs/design-system.md`)](docs/design-system.md) — Paper & Pebble v4 Token 与排版 | [变更日志 (`CHANGELOG.md`)](CHANGELOG.md) — 版本演进与发行记录 |
| [全栈测试指南 (`docs/testing.md`)](docs/testing.md) — Rust / Vitest / Playwright 验收清单 | |

## 开源许可与致谢

本项目基于 **[MIT License](LICENSE)** 开源（`Copyright © 2026 Weiney`）。
感谢 [`zephyr4123/snug`](https://github.com/zephyr4123/snug) 提供 macOS 虚拟副屏自适应生态，感谢 **Parsec VDD** 提供 Windows 虚拟显示驱动能力，感谢 [Nerd Fonts](https://www.nerdfonts.com/) 提供 `Symbols Nerd Font Mono`（[字体许可](packages/ui/src/viewer/terminal/fonts/LICENSE.txt)）。
