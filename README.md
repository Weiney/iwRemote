<div align="center">

<img src="apps/web/public/favicon.svg" width="80" height="80" alt="iwRemote Blinky Logo" />

# iwRemote

**零中心服务端 · 端到端加密 · 跨平台 P2P 远程桌面与自适应虚拟屏套件**

*Serverless-First, End-to-End Encrypted Direct P2P Remote Desktop, Adaptive Virtual Display & PTY Terminal Suite*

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
  <a href="#核心特性">核心特性</a> &nbsp;·&nbsp;
  <a href="#下载与平台支持">下载安装</a> &nbsp;·&nbsp;
  <a href="#快速上手">快速上手</a> &nbsp;·&nbsp;
  <a href="#架构与文档">架构与文档</a>
</p>

</div>

**iwRemote** 基于原生 **Rust 多 Crate 引擎**（`tao` + `wry` OS WebView）与 **TypeScript / React 19 / Capacitor 7** 构建，彻底省去中心账号墙与云端信令服务，让连接路径、临时口令与端到端密钥始终掌握在你的设备本地。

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
    <td align="center"><sub><code>iwr://</code> 深链直连 · <code>1080×1842</code> 竖屏虚拟屏 · 双胶囊与 5 球轮盘 · 窗口工作台 · 中文直传条</sub></td>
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
      <b>硬件 H.264 与自适应虚拟屏</b><br/>
      <sub>VideoToolbox H.264 + WebCodecs 硬解（自适应 JPEG/PNG 静帧补全），协同 Windows 3 级 Parsec VDD、macOS <a href="https://github.com/zephyr4123/snug"><code>snug</code></a> 窗口还原与 Linux Wayland/X11。</sub>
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
      <b>移动端、妙控键盘与 Apple Pencil</b><br/>
      <sub>iPadOS 原生全屏与防休眠、底部双胶囊变形与 5 球轮盘、零黑边中文 IME 直传条、妙控键盘间接滚动、Apple Pencil 压感/倾角与 3 模式触控引擎。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <b>开发者工作台与流式传输</b><br/>
      <sub>多标签 PTY 终端（内置离线 <code>Symbols Nerd Font Mono</code>）、双向 PNG 剪贴板、文件夹递归上传、流式 STORE ZIP 下载、窗口工作台与无损截图。</sub>
    </td>
    <td width="50%" valign="top">
      <b>轻量单文件与 Ed25519 自更新</b><br/>
      <sub>桌面端基于原生 OS WebView 构建仅 ~12–14 MB，内置 GitHub Release 检查与 <code>SHA256SUMS</code> + Ed25519 双重校验自动升级；完整细节见 <a href="docs/features.md">完整特性文档</a>。</sub>
    </td>
  </tr>
</table>

## 下载与平台支持

所有正式发行包与 `SHA256SUMS.txt` 均发布于 [GitHub Releases](https://github.com/Weiney/iwRemote/releases)：

| 平台 | 角色 | 产物 (`v3.1.2`) | 体积 | 核心系统能力 |
|---|---|---|---|---|
| **Windows x64** | 被控 + 主控 | `iwRemote-windows-x64.exe` / `-portable.zip` | ~14 MB / ~5.5 MB | WebView2、Parsec VDD 3 级虚拟屏、`iwRemoteService` Winlogon 解锁、`Windows Hello` / `DPAPI` |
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
