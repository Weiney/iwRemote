<div align="center">

<img src="apps/web/public/favicon.svg" width="76" height="76" alt="iwRemote Logo" />

# iwRemote

**让手机与平板像原生 App 一样操控电脑**

免账号直连 · 端到端加密 · ~12 MB 极速单文件（Windows · macOS · Linux · iOS · Android · Web）

<p>
  <a href="https://github.com/Weiney/iwRemote/releases"><img src="https://img.shields.io/badge/release-v3.1.2-059669?style=flat-square" alt="Release v3.1.2" /></a>
  <a href="https://github.com/Weiney/iwRemote/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/Weiney/iwRemote/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status" /></a>
  <a href="#立即下载"><img src="https://img.shields.io/badge/Platforms-Win%20%C2%B7%20macOS%20%C2%B7%20Linux%20%C2%B7%20iOS%20%C2%B7%20Android%20%C2%B7%20Web-334155?style=flat-square" alt="Platforms" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-18181b?style=flat-square" alt="License MIT" /></a>
</p>
<p>🌐 <b>简体中文</b> · <a href="README.en.md">English</a><br/><a href="#立即下载">立即下载</a> · <a href="#为什么选择-iwremote">核心亮点</a> · <a href="#移动端与平板体验">移动端体验</a> · <a href="#进阶文档与源码">进阶文档</a></p>
</div>

<table>
  <tr><th width="72%" align="center">🖥️ 桌面端（Windows · macOS · Linux）</th><th width="28%" align="center">📱 移动端（iOS · iPadOS · Android）</th></tr>
  <tr>
    <td align="center" valign="middle"><img src="docs/assets/demo-desktop.gif" alt="iwRemote 桌面端功能演示" width="100%" /></td>
    <td align="center" valign="middle"><img src="docs/assets/demo-mobile.gif" alt="iwRemote 移动端功能演示" width="100%" /></td>
  </tr>
  <tr>
    <td align="center"><sub>免配置生成连接二维码 · 局域网自动发现与远程开机（WoL） · 内置多标签终端与文件互传</sub></td>
    <td align="center"><sub>电脑软件按手机屏比例清晰铺满 · 拼音首字母秒切应用 · 底部单手双胶囊盲操</sub></td>
  </tr>
</table>

## 立即下载

| 平台 | 一键下载（`v3.1.2`） | 体积与说明 |
|---|---|---|
| **Windows (`x64`)** | [`iwRemote-windows-x64.exe`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-windows-x64.exe)（安装版） · [`iwRemote-windows-x64-portable.zip`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-windows-x64-portable.zip)（绿色便携版） | ~14 MB · 被控 + 主控，原生内置移动端全屏适配与应用面板 |
| **macOS (`Apple Silicon` / `Intel`)** | [`iwRemote-macos-arm64.dmg`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-macos-arm64.dmg)（Apple Silicon） · [`iwRemote-macos-x64.dmg`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-macos-x64.dmg)（Intel） | ~12 MB · 被控 + 主控，开箱无缝协同 [Snug](https://github.com/zephyr4123/snug) |
| **Linux (`x64`)** | [`iwRemote-linux-x64.deb`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-linux-x64.deb) · [`iwRemote-linux-x64.tar.gz`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-linux-x64.tar.gz) | ~12 MB · 被控 + 主控，支持 Wayland 与 X11 |
| **iOS / iPadOS** | [`iwRemote-ios-unsigned.ipa`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-ios-unsigned.ipa) | ~2.3 MB · 主控端，支持妙控键盘与 Apple Pencil 透传 |
| **Android** | [`iwRemote-android.apk`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-android.apk) | ~4.8 MB · 主控端，全套单手胶囊触控体验 |
| **Web 浏览器** | [`iwRemote-web.zip`](https://github.com/Weiney/iwRemote/releases/latest/download/iwRemote-web.zip) | ~1.6 MB · 零安装浏览器加密直连，支持静态自托管 |

全部发行产物与校验清单见 [全部发行包与校验文件 (`SHA256SUMS.txt`)](https://github.com/Weiney/iwRemote/releases/latest)。

**30 秒两步连接：**
1. **电脑打开 iwRemote**：无需注册登录，首页自动生成本机连接口令与二维码。
2. **扫码或一键直连**：手机点击「分享链接 / 扫码」即刻多路竞速直连；电脑或浏览器可在「局域网在线设备」一键直连（关机设备支持 WoL 远程唤醒）。

<details>
<summary>💡 首次运行权限、无头守护与自建盲转中继（按需展开）</summary>

- **macOS**：首次打开未公证应用可执行 `xattr -cr /Applications/iwRemote.app`，并在「系统设置 → 隐私与安全性」开启**屏幕录制**与**辅助功能**（配合 `brew install --cask snug` 即可启用 macOS 手机专属屏适配）。
- **Windows**：如需远程解锁锁屏 / UAC 安全桌面，可在「设置 → 高级选项 → 安全与锁屏」一键启用 `iwRemoteService`。

```bash
# 无头被控宿主机（CLI 守护模式，不创建桌面窗口）
iwRemote --headless-host --port 21120
# 自建零知识盲转中继（仅转发端到端加密密文）
iwRemote --relay --port 21121 --relay-token "your-secret-relay-token"
```

</details>

## 为什么选择 iwRemote

<table>
  <tr>
    <td width="50%" valign="top"><b>📱 手机控电脑，告别黑边与搓鼠标</b><br/>macOS 原生无缝协同 <a href="https://github.com/zephyr4123/snug">Snug</a>（<a href="docs/snug-macos-integration.md">集成说明</a>），<b>Windows 直接内置同款移动端单页全屏适配与拼音应用面板</b>；软件贴合手机/平板比例清晰铺满，挂断后原桌面窗口无痕归位。</td>
    <td width="50%" valign="top"><b>⚡ 免注册零依赖，~12 MB 打开即连</b><br/>不设账号墙、不依赖第三方中心服务器；内置局域网自动发现与远程唤醒（WoL），扫码多路地址竞速直连（兼容 Tailscale / WireGuard 与自建零知识中继），临时救急还能用浏览器零安装直连。</td>
  </tr>
  <tr>
    <td width="50%" valign="top"><b>🔒 离手即锁屏，全链路端到端加密</b><br/>画面与输入全程端到端加密并校验设备指纹；支持物理显示器一键<b>防窥黑屏</b>、挂断 <b>0 秒自动锁屏</b>、Windows 锁屏/UAC 远程穿透解锁，并用 <code>Face ID</code> / <code>Touch ID</code> / <code>Windows Hello</code> 守护本机已存密码。</td>
    <td width="50%" valign="top"><b>🛠️ 为开发者与高频移动办公打磨</b><br/>内置多标签远程终端（自带离线 Nerd Font 图标，随时看日志、跑 CLI / Claude Code）、双向图片剪贴板、文件夹断点互传，以及签名校验一键自更新。</td>
  </tr>
</table>

## 移动端与平板体验

在「电脑软件单页铺满手机屏」之上，iwRemote 针对小屏单手盲操、软键盘遮挡与平板外设重做了整套输入体验：

- **拇指区双胶囊与扇形轮盘**：底部左右双胶囊贴合单手热区，长按不抬手划出扇形即可盲切多台主机、触控模式、粘贴、截图与防窥黑屏；横滑胶囊带震动秒切多显示器。
- **三模式直觉触控 + 拼音秒切软件**：随手切换**灵动惯性滚屏**（像刷原生手机页面）、**虚拟触控板微操**与 **1:1 直触**；三指上滑输入拼音首字母秒开电脑软件，底部横滑秒切活跃窗口。
- **点输入框自动弹键盘并防遮挡抬升**：轻点远端输入框自动唤起手机键盘，光标位于下半屏时画面自动平滑上移避让遮挡，配齐零黑边中文输入条与双击锁定修饰键栏。
- **iPad Pro 桌面级外设直通**：沉浸全屏防休眠，接入**妙控键盘 / 物理键鼠**自动收起软键盘并支持触控板双指平滑滚动；**Apple Pencil** 原生透传压感与倾角并隔离手掌误触。

> 完整触控手势表、CLI 参数与加密协议细节请参阅 **[完整特性文档](docs/features.md)**。

## 进阶文档与源码

[完整特性与 CLI](docs/features.md) · [通信协议规范](docs/protocol.md) · [macOS Snug 集成](docs/snug-macos-integration.md) · [UI 设计系统](docs/design-system.md) · [测试指南](docs/testing.md) · [贡献指南](CONTRIBUTING.md) · [安全政策](SECURITY.md) · [变更日志](CHANGELOG.md)

<details>
<summary>🛠️ 从源码本地构建（Rust ≥ 1.85 · Node.js ≥ 22 · pnpm 12）</summary>

```bash
pnpm install && pnpm --filter @iwr/web build && cargo build --release -p iwr-desktop
```

Linux 系统依赖与 iOS / Android 原生打包步骤详见 [CONTRIBUTING.md](CONTRIBUTING.md)。

</details>

本项目基于 **[MIT License](LICENSE)** 开源（`Copyright © 2026 Weiney`）。致谢 [`zephyr4123/snug`](https://github.com/zephyr4123/snug)、**Parsec VDD** 与 [Nerd Fonts](https://www.nerdfonts.com/)（`Symbols Nerd Font Mono`，[字体许可](packages/ui/src/viewer/terminal/fonts/LICENSE.txt)）。
