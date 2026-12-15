# iwRemote Design System (`Paper & Pebble v4`)

## 1. Atmosphere & Identity

A calm, precision-engineered remote workstation utility. Quiet when idle, unmistakable at the primary connection action, and native to its host platform — Paper Stone daylight clarity on light surfaces, Graphite Ink focus in dark mode, and tactile concentric geometry that frames live endpoints and peer status without visual noise.

**Signature**: Muted architectural depth — crisp translucent top/bottom chrome over warm Paper Stone (`#f4f5f7`) and deep Graphite Ink (`#141518`) backgrounds, paired with inset-grouped surfaces separated by subtle `1px` hairlines and a single high-contrast monochrome ink CTA (`#18181b` / `#f4f4f5`).

---

## 2. Color

All colors trace directly to `packages/ui/src/shared/theme.css`. No raw hex values outside `theme.css` tokens.

### Palette

| Role | Token | Light (`:root`) | Dark (`[data-theme="dark"]`) | Usage |
|---|---|---|---|---|
| Background / canvas | `--iwr-bg` | `#f4f5f7` | `#141518` | App viewport canvas (`Paper Stone` / `Graphite Ink`) |
| Surface / primary | `--iwr-surface` | `#ffffff` | `#1d1f24` | Grouped cards, mobile input groups, option rows |
| Surface / elevated | `--iwr-surface-elevated` | `#ffffff` | `#23262d` | Active segmented thumb, focused inputs, popovers |
| Surface / track | `--iwr-surface-track` | `#eaecef` | `#252830` | Segmented control track |
| Surface / secondary | `--iwr-surface-2` | `#eceef2` | `#282b33` | Tonal secondary pills, badges, pressed icon slots |
| Surface / hover wash | `--iwr-surface-hover` | `#f8f9fb` | `#23262d` | Elevated interactive card & disclosure row hover wash |
| Surface / active wash | `--iwr-surface-active` | `#f1f3f6` | `#282b33` | Tactile interactive card & disclosure row pressed wash |
| Surface / glass | `--iwr-surface-glass` | `rgba(255, 255, 255, 0.88)` | `rgba(24, 26, 31, 0.90)` | Translucent mobile header & bottom tab bar |
| Text / primary | `--iwr-text` | `#111827` | `#f4f4f5` | Headings, host names, active tab labels, inputs |
| Text / secondary | `--iwr-text-2` | `#52525b` | `#b4b4bd` | Section captions, hints, secondary metadata |
| Text / tertiary | `--iwr-text-3` | `#5f6775` | `#a8afb9` | Inactive tabs, placeholders, empty captions |
| Border / hairline | `--iwr-border` | `rgba(15, 23, 42, 0.075)` | `rgba(255, 255, 255, 0.08)` | Card edges, grouped row dividers, header/nav rules |
| Border / strong | `--iwr-border-strong` | `rgba(15, 23, 42, 0.14)` | `rgba(255, 255, 255, 0.15)` | Interactive action cards, pill borders, focus edges |
| CTA / primary ink | `--iwr-primary-ink` | `#18181b` | `#f4f4f5` | Screen's single primary action (`连接`, `+ 添加设备`) |
| CTA / primary ink fg | `--iwr-primary-ink-fg` | `#ffffff` | `#18181b` | Primary CTA label & icon |
| CTA / hover | `--iwr-primary-ink-hover` | `#27272a` | `#e4e4e7` | Primary CTA hover |
| Accent / soft wash | `--iwr-accent-soft` | `rgba(24, 24, 27, 0.06)` | `rgba(244, 244, 245, 0.10)` | Active mobile tab halo, selected popover option |
| Focus ring | `--iwr-focus-ring` | `rgba(24, 24, 27, 0.68)` | `rgba(244, 244, 245, 0.72)` | Keyboard `:focus-visible` `2.5px` ring |
| Status / live emerald | `--iwr-success` | `#047857` | `#34d399` | Online dot, recognized link status |
| Status / live soft | `--iwr-success-soft` | `#e8f8f0` | `rgba(52, 211, 153, 0.14)` | Online pill tint (desktop / alert) |
| Status / warning | `--iwr-warning` | `#d97706` | `#fbbf24` | Permission / driver warnings |
| Status / error | `--iwr-danger` | `#dc2626` | `#f87171` | Connection alerts, validation borders |
| Status / error ink | `--iwr-danger-ink` | `#b91c1c` | `#fca5a5` | Delete icon & error text contrast |
| Status / error soft | `--iwr-danger-soft` | `#fee2e2` | `rgba(248, 113, 113, 0.16)` | Error banner & danger hover background |
| Shadow / hover lift | `--iwr-shadow-hover` | `0 4px 12px rgba(15, 23, 42, 0.06), 0 1px 3px rgba(15, 23, 42, 0.04)` | `0 6px 16px rgba(0, 0, 0, 0.36), 0 2px 4px rgba(0, 0, 0, 0.24)` | Interactive card hover elevation |

### Rules
- One primary monochrome CTA (`--iwr-primary-ink`) per screen: `"连接"` on Mobile Home, `"+ 添加设备"` on Mobile Devices. Device row `"连接"` buttons use tonal secondary pills (`--iwr-surface-2`) so they never compete with the toolbar CTA.
- Zero decorative purple/indigo accents on mobile controls: mobile virtual display toggles use neutral iOS rows (`--iwr-surface`) and unified `brand` segmented controls (`--iwr-surface-elevated` thumb).
- Zero 1-side coloured accent stripes (`border-left: 4px solid ...`), zero `::before`/`::after` accent bars, zero `>= 2px` accent outlines on cards. Only keyboard `:focus-visible` rings and input validation use coloured edges.

---

## 3. Typography

### Font Stack
- **Primary**: `var(--iwr-font)` — `"Segoe UI Variable Display", "Segoe UI Variable Text", -apple-system, BlinkMacSystemFont, "PingFang SC", "Microsoft YaHei UI", "Microsoft YaHei", sans-serif`
- **Monospace**: `var(--iwr-mono)` — `"Cascadia Mono", "SF Mono", "JetBrains Mono", Consolas, "Liberation Mono", "Symbols Nerd Font Mono", monospace` (strictly for IP:Port addresses, device fingerprints, passcodes, and version numbers; never as decorative costume).

### Mobile Scale (iOS Utility Floor: `17px` body, `>= 1.25x` heading floor)

| Role | Size | Weight | Line Height | Tracking | Usage |
|---|---|---|---|---|---|
| Section / Empty Heading (`h2`) | `21.5px` | `700` | `1.25` | `-0.02em` | Mobile empty-state heading, visible section titles (`>= 1.25x` over `17px`) |
| Brand Title | `17px` | `700` | `1.3` | `-0.02em` | Mobile header `"iwRemote"` |
| Body / Primary Row | `17px` | `500–600` | `1.35` | `0` | Inputs (`addr`, `password`), primary CTA, hero title, device host name, setting label |
| Secondary / Sub-label | `14–15px` | `400–500` | `1.4` | `0` | Hero subtitle (`13.5px`), setting hints (`15px`), IP:port (`14px` mono), segmented labels (`14–15px`) |
| Group Caption | `13px` | `600` | `1.35` | `0.01em` | Inset-grouped section headers (`触控与输入`, `画面与显示`, `安全与锁屏`, `外观与设备`) |
| Status / Badge / Tab | `11–12.5px` | `500–600` | `1.35` | `0` | Mobile header status (`12.5px`), fingerprint pill (`12px` mono), bottom tab label (`11px`) |

### Desktop Compact Scale (macOS / Windows >= 700×460 Zero-Scroll Utility Budget)

| Role | Size | Weight | Line Height | Tracking | Usage |
|---|---|---|---|---|---|
| Page Title (`h1`) | `16px` | `700` | `1.3` | `-0.02em` | Desktop page headings (`.iwr-page__title`) |
| Card Title (`h2`) | `14.5px` | `700` | `1.3` | `-0.015em` | Primary card headers (`.iwr-card__title`) |
| Accordion Trigger Title | `13px` | `600` | `1.45` | `0` | Collapsible `"高级选项"` trigger heading (`.iwr-accordion-trigger__title`) |
| Setting Row Label | `12.5px` | `500` | `1.3` | `0` | Compact desktop setting labels (`.iwr-setting__label`) |
| Group Caption (`h2`/`h3`) | `12px` | `700` | `1.45` | `-0.01em` | Core bento & security subcard captions (`.iwr-settings__card-title`, `--iwr-text-2` ink + bold weight) |
| Setting / Accordion Hint | `11–11.5px` | `400` | `1.24–1.45` | `0` | `.iwr-setting__hint` (`11px` / `1.24` >= `11px` floor) & `.iwr-accordion-trigger__hint` (`11.5px`), `--iwr-text-3` |

Desktop `--topbar` utility cards intentionally use this dense ramp (`>= 11px` floor, `12px` bold `--iwr-text-2` section headers differentiated from `12.5px` medium `--iwr-text` labels) to guarantee zero vertical scrollbar at `700×460` and `740×470`.

### Rules
- Numerals on counts, ports, IPs, fingerprints, and passcodes always use `font-variant-numeric: tabular-nums` (`.iwr-tabular`).
- Screen `<h1>` and section `<h2>` landmarks stay semantically intact (`.iwr-sr-only` where native iOS layout omits oversized visual titles) so heading hierarchy and B8 `>= 1.25x` scale ratio hold simultaneously.

---

## 4. Spacing & Layout

### Base Unit (4px)

| Token | Value | Usage |
|---|---|---|
| `--space-1` | `4px` | Icon-to-badge tight gap, tab bar top/bottom pad |
| `--space-2` | `8px` | Sibling action gap (`>= 8px` between touch targets), control gaps |
| `--space-3` | `12px` | Inset row vertical padding, form element stack, section gap |
| `--space-4` | `16px` | Horizontal safe page gutter, inset card horizontal padding |
| `--space-5` | `20px` | Empty-state vertical breathing room |
| `--space-6` | `24px` | Major group separation (`>= 2x` inner gap) |

### Layout Lines (Mobile Shell & 3 Main Screens)
- **Mobile Shell (`Shell`)**: `Layout: column shell (min-height 100dvh, fixed translucent .iwr-mobile-header top + scrollable <main class="iwr-content"> flex-1 + fixed hairline <nav class="iwr-nav" data-layout="tabs"> bottom); safe-area insets on top/bottom/sides; scrollTop resets to 0 on route change; unreachable-host fallback none (local client shell).`
- **Mobile Home (`远程控制`)**: `Layout: single-column stack (gap 12px, padding 12px 14px 20px) inside scrollable <main>; 1) full-width QR scan hero action card -> 2) unified manual connect card (Address -> Password -> Remember Password -> Adaptive Virtual Screen -> Connection Options 0fr/1fr drawer -> bottom footer with inline errors and full-width 48px primary "连接" button) -> 3) compact LAN & Recents discovery card; unreachable-host fallback inline role="alert" banner inside .iwr-m-connect-footer.`
- **Mobile Devices (`设备列表`)**: `Layout: single-column stack (gap 12px); sticky-feel top toolbar (row 1: flex-1 search input + 44px primary "+ 添加设备" button; row 2: full-width 4-segment filter) -> unified single empty card when all 3 lists are empty under "全部", or stacked inset device cards with 2-line identity top + hairline-separated action strip with trailing right-aligned "连接" pill; unreachable-host fallback inline role="alert" banner above cards.`
- **Mobile Settings (`设置`)**: `Layout: single-column stack (gap 18px between 4 inset-grouped sections: 触控与输入, 画面与显示, 安全与锁屏, 外观与设备) -> centered brand/E2EE footer; toggle rows stay single-line horizontal (label left, 44px Switch flush right); segmented controls stack cleanly full-width below label; unreachable-host fallback inline validation alert below invalid field.`
- **Desktop / Web Settings (`设置`)**: `Layout: 2-column core bento (.iwr-settings__bento:not(.iwr-settings__bento--single) with flex: 0 0 auto; min-height: clamp(228px, calc(100dvh - 152px), 420px) on web or clamp(212px, calc(100dvh - 198px), 400px) when .iwr-settings__update is present, and flex: 1 0 auto; max-height: 96px rows on --topbar; collapses cleanly to natural height below 640px and in --single) -> optional compact desktop software-update strip (.iwr-settings__update) -> full-width collapsible advanced accordion card (.iwr-settings__advanced, padding: 0 with edge-to-edge concentric .iwr-accordion-trigger, 0.00px y-shift under pointer when toggled) -> bottom-anchored footer; zero vertical scroll on --topbar when collapsed at >= 700×460.`

---

## 5. Components & Screen Briefs

### Screen Brief: Mobile Shell (`Shell.tsx`)
- **Primary action**: Bottom tab navigation (`远程控制`, `设备列表`, `设置`).
- **Information priorities 1–3**: 1) Active page content (`<main>`), 2) Live online/offline status & theme toggle in quiet top header, 3) 3-tab bottom bar with lightweight tonal active pill.
- **Left out on purpose**: Heavy segmented-control trough inside bottom footer; bordered green status box when online.
- **Required content**: `BlinkyMark` (interactive), `"iwRemote"` brand text, `StatusPill` (`"在线"` / `"离线"`), theme toggle (`44×44`), `<main>` before `<nav data-layout="tabs">`, 3 tab links with icons & labels, `scrollTop = 0` reset on tab change.

### Screen Brief: Mobile Home (`远程控制`, `ConnectCard.tsx`)
- **Primary action**: Full-width `"连接"` primary ink CTA button (`48px` height).
- **Information priorities 1–3**: 1) `"扫码一键连电脑"` quick-scan hero card, 2) Unified manual connect card (`地址` + `密码` -> `记住密码` + `自适应虚拟屏` + collapsible `连接选项` -> bottom full-width `"连接"` primary CTA), 3) Discovered LAN & recent peers card.
- **Left out on purpose**: Duplicate inline `.iwr-cmdbar__scan` QR button inside address field (kept on `web` only); redundant visual `"远程控制设备"` card title (retained as `.iwr-sr-only`); detached split boxes between inputs, options, and submit button; purple `.iwr-snug-bar` highlight; 2 stacked Blinky empty mascots when both LAN and Recents are empty.
- **Required content**: `[data-testid="mobile-scan-hero"]`, `#iwr-connect-title` (`"远程控制设备"`), `"已识别直连配置"` pill when link parsed, `"地址"` / `"目标地址"` (`inputMode="url"`, `autoCapitalize="none"`, `autoCorrect="off"`), `"密码"` / `"连接密码"`, `"记住密码"` `<input type="checkbox">` label with pill switch visual, `"自适应虚拟屏"` switch (hidden in `file`/`terminal` mode), `"连接选项"` disclosure with synced `<select id={modeId}>` (`"连接模式"`) and `"虚拟屏比例"` segmented control (`accent="brand"`), bottom `"连接"` submit button, LAN & Recents sections with `"移除"` button on recents.

### Screen Brief: Mobile Devices (`设备列表`, `DevicesPage.tsx`)
- **Primary action**: Toolbar `"+ 添加设备"` primary ink button (`44px` height, inline beside search).
- **Information priorities 1–3**: 1) Search + `"+ 添加设备"` + 4-way filter bar, 2) Discovered LAN / saved Address Book / Recent hosts with right-anchored `"连接"` pill, 3) Single unified empty state when all lists are empty under `"全部"`.
- **Left out on purpose**: Separate toolbar row for `"+ 添加设备"`; 3 stacked Blinky empty cards under `"全部"` when empty; compact secondary empty Blinky cards when another list already has devices.
- **Required content**: `h1.iwr-sr-only` (`"设备列表"`), search input + clear button, 4-tab filter (`全部 | 局域网在线 | 地址簿 | 最近连接`), `"+ 添加设备"` button, device rows with host name, `IP:port`, tappable fingerprint pill, utility icon buttons (`44×44`), trailing `"连接"` tonal pill (no `.iwr-btn--primary`), `AddressDialog`, clipboard toast.

### Screen Brief: Mobile Settings (`设置`, `SettingsPage.tsx`)
- **Primary action**: Direct inline preference switches and segmented selectors (no primary CTA button; every setting persists immediately).
- **Information priorities 1–3**: 1) Touch & Input (`触控模式`, `键盘弹出`, `同步剪贴板`), 2) Display & Video (`画质`, `缩放方式`, `编码`, `显示连接信息`), 3) Security (`使用已保存连接密码时需本机验证`) & Appearance/Device (`主题`, `语言`, `设备名称`).
- **Left out on purpose**: Collapsed `"高级选项"` accordion (`settings-advanced-toggle`) on mobile; duplicate `"版本"` row inside the card (shown in footer); host-only port/LAN/autostart/winlogon settings.
- **Required content**: 4 section landmarks (`触控与输入`, `画面与显示`, `安全与锁屏`, `外观与设备`), all client settings controls, custom quality `SmoothAccordion` (`码率 (Mbps)`, `帧率 (fps)`), `footer[data-testid="settings-footer"]`.

### Screen Brief: Desktop / Web Settings (`设置`, `SettingsPage.tsx`)
- **Primary action**: Direct inline preference switches/selectors inside the 2-column core bento, plus the full-bleed `"高级选项"` collapsible accordion card for security, host/port, and advanced viewer tuning.
- **Information priorities 1–3**: 1) Full-frame 2-column core bento (Display/Quality + General/Appearance, `flex: 0 0 auto; min-height: clamp(228px, calc(100dvh - 152px), 420px)` on web or `clamp(212px, calc(100dvh - 198px), 400px)` when `.iwr-settings__update` is present on `.iwr-settings__bento:not(.iwr-settings__bento--single)` with `flex: 1 0 auto; max-height: 96px` rows so both cards fill proportionally without bottom canvas gap, inner white void, or pointer jump; `<= 640px` and `--single` stay compact), 2) Compact desktop software-update card (`.iwr-settings__update`, when `adapter.checkForUpdates` is supported) + collapsed `"高级选项"` card matching core rail alignment without inflating `--topbar` height (`0.00px` y-shift on expand/collapse), 3) Bottom-anchored version/E2EE footer.
- **Left out on purpose**: Nested inset button gaps or `scale(...)` press shrinkage inside `.iwr-settings__advanced`; clipped `overflow: hidden` on the outer card.
- **Required content**: 2-column `.iwr-settings__core` bento, optional `[data-testid="software-update-section"]` on desktop, `[data-testid="settings-advanced-toggle"]` (`aria-expanded`), `SmoothAccordion` housing `.iwr-settings__subcard` (security) and 2-column `.iwr-settings__advanced-body`, `footer[data-testid="settings-footer"]`.

### Shared Primitives
- **SegmentedControl**: `--iwr-surface-track` container (`3px` pad, `10px` radius), `--iwr-surface-elevated` sliding thumb (`7.5px` radius, `--iwr-ease-pill` `280ms`), `44px` mobile hit height, synced `.iwr-sr-only` `<select>` for label/test compatibility.
- **Switch**: `44×44` mobile hit target wrapping a `40×22` pill track, `--iwr-primary-ink` when checked, `--iwr-ease-spring` `220ms` thumb translation.
- **Mobile Inset Group (`.iwr-m-connect-card`, `.iwr-m-settings-card`)**: `--iwr-surface` background, `1px solid var(--iwr-border)`, `14–16px` outer radius, `1px solid var(--iwr-border)` inset/full-width hairlines between rows with zero nested card borders.
- **Collapsible Accordion Card (`.iwr-settings__advanced` + `.iwr-accordion-trigger`)**: Outer card sets `padding: 0`, `14px` (`--iwr-radius-lg`) radius, and keeps `overflow` unclipped; on `:has(> .iwr-accordion-trigger:hover)` / `:active` it elevates to `--iwr-border-strong` and `--iwr-shadow-hover` / `--iwr-shadow-sm`. Full-bleed trigger uses concentric `calc(var(--iwr-radius-lg) - 1px)` (`13px`) radius (square bottom corners when `aria-expanded="true"`), `--iwr-surface-hover` / `--iwr-surface-active` washes, a fixed `24×24` `.iwr-accordion-trigger__icon` tonal squircle slot (`--iwr-accent-soft` on hover/open, `--iwr-surface-2` on press) around the rotating chevron, state-stable box geometry (zero `transform: scale(...)` on press), concentric `2.5px` outer `:focus-visible` ring when collapsed or `2px` inset ring when expanded, and full-bleed `1px solid var(--iwr-border)` top hairlines aligning `.iwr-settings__subcard` and `.iwr-settings__advanced-body` with `.iwr-settings__core`.

---

## 6. Motion & Interaction

| Type | Duration | Easing | Usage |
|---|---|---|---|
| Micro | `80–150ms` | `--iwr-ease-out` `cubic-bezier(0.22, 1, 0.36, 1)` | Button press (`scale(0.975)`), hover wash, focus ring |
| Standard | `220–240ms` | `--iwr-ease-island` `cubic-bezier(0.32, 0.72, 0, 1)` | Disclosure `0fr <-> 1fr` drawer, bottom sheets |
| Pill / Thumb | `280ms` | `--iwr-ease-pill` `cubic-bezier(0.25, 1.05, 0.35, 1)` | Bottom tab indicator & `SegmentedControl` thumb glide |
| Spring | `220–320ms` | `--iwr-ease-spring` `cubic-bezier(0.16, 1, 0.3, 1)` | Switch thumb, chevron rotation, Blinky reactions |

- Only `transform`, `opacity`, and `grid-template-rows` (on CSS Grid drawers) animate; under `@media (prefers-reduced-motion: reduce)`, positional/scale motion collapses to `140ms linear` opacity cross-fades.
- Controls keep fixed box dimensions across idle/busy/disabled states (`48px` primary button swaps `ArrowRight` <-> `Loader2` at equal `16px` size).

---

## 7. Depth & Surface

- **Strategy**: Tonal surfaces + `1px` hairlines (`--iwr-border` / `--iwr-border-strong`) with `--iwr-shadow-hover` elevation on interactive card hover, and translucent glass (`backdrop-filter: blur(24px) saturate(180%)`) strictly reserved for the fixed mobile header & bottom tab bar chrome.
- **Concentric Radius Ramp**:
  - Cards & inset groups: `14px` (`--iwr-radius-lg`), full-bleed inner accordion triggers: `13px` (`calc(var(--iwr-radius-lg) - 1px)`)
  - Primary CTA & hero action card: `12–14px` (with `40×40` inner icon badge at `10px` radius: `14 - 4 = 10px`)
  - Segmented tracks & secondary buttons: `10–11px` (`--iwr-radius`), inner thumb `7.5px`
  - Pills & avatars: `999px` (pills), `10px` (mobile `38×38` device avatars), `6px` (`--iwr-radius-xs`, `24×24` accordion icon slots)

---

## 8. Accessibility Constraints & Accepted Debt

### Constraints (WCAG 2.2 AA)
- **Contrast (1.4.3 / 1.4.11)**: Body text `>= 4.5:1`, large text & control borders/icons `>= 3:1` in both Light Paper Stone and Dark Graphite Ink, including disabled primary button (`#e4e4e7`/`#52525b` light, `#2e323b`/`#9ca3af` dark).
- **Focus (2.4.7 / 2.4.11)**: Every interactive element exposes a `2.5px` `--iwr-focus-ring` on `:focus-visible`; collapsed disclosure buttons are excluded from tab order until expanded while keeping `<select>` label bindings reachable.
- **Target Size (2.5.8 & Mobile D1)**: All mobile interactive targets `>= 44×44 CSS px` with `>= 8px` spacing between neighbors.
- **Reflow (1.4.10)**: Single-column flex/grid with `min-width: 0` and wrapping action rows so `320px` and `393px` viewports have `0px` horizontal overflow.
- **Draft Guard**: `npx tsx check-draft-guard.ts packages/ui/src/` must exit `0`.

### Accepted Debt
| Item | Location | Why accepted | Owner / Exit |
|---|---|---|---|
| Translucent `backdrop-filter` on mobile chrome | `.iwr-mobile-header`, `.iwr-shell--tabs .iwr-nav` | Requested native iOS translucent navigation & tab bar aesthetic | UI Shell / Permanent iOS material |

---

## 9. Ideal State & Gap Ledger

- **Personas & Journeys**: iOS/Android controller user connecting via QR scan, manual IP/password, LAN discovery, or saved address book; tuning touch, display, and biometric lock settings on portrait phones (`393×852`) and ultra-narrow widths (`320px`).
- **Ideal State**: Quiet native iOS utility chrome with scroll reset on tab switches, single unmistakable QR + Connect path on Home, unified empty state and right-aligned `Connect` hierarchy on Devices, and flat 4-group inset Settings with right-aligned switches.

| ID | Screen / State | Gap | Rule / Principle | Evidence | Fix | Proof | Status |
|---|---|---|---|---|---|---|---|
| G1 | Mobile Shell | Tab switch preserved `scrollTop` from previous tab | Navigation predictability | `Shell.tsx` `<main>` lacked scroll reset effect | Reset `contentRef.current.scrollTop = 0` on `[active]` change | Unit test in `routes.test.tsx` | Fixed |
| G2 | Mobile Shell | Bottom tab bar wrapped a segmented trough inside a footer box (double box) | Visual restraint / Craft | `app.css` `.iwr-shell--tabs .iwr-nav__links` had `--iwr-surface-track` + `3px` pad | Remove outer trough background/padding; use compact tonal `::before` halo | Visual & CSS inspection + `routes.test.tsx` | Fixed |
| G3 | Mobile Home | Duplicate QR icon button inside address input + buried command-bar submit + purple snug pill + double empty mascot | Single primary action / Subtraction | `ConnectCard.tsx` rendered `.iwr-cmdbar__scan` and desktop `.iwr-cmdbar` on mobile | Omit `.iwr-cmdbar__scan` on mobile; build grouped input + 48px primary `"连接"` CTA + inset options + collapsible `"连接选项"` + single compact peer empty | `home.test.tsx`, `qr-scan.test.tsx`, `terminal-app.test.tsx` | Fixed |
| G4 | Mobile Devices | `"+ 添加设备"` detached on row 2; 3 stacked Blinky empty cards under `"全部"`; `"连接"` order varied across lists | Visual hierarchy / Consolidation | `DevicesPage.tsx` rendered 3 full empty sections & inconsistent action order | Inline search + `"+ 添加设备"`; single unified empty card when all empty; compact LAN empty when others populated; `"连接"` pill last in `.iwr-list__actions` | `routes.test.tsx`, `terminal-app.test.tsx` | Fixed |
| G5 | Mobile Settings | Key client settings buried under `"高级选项"` accordion; switches wrapped onto second line | Direct access / Native iOS layout | `SettingsPage.tsx` hid touch/security/device name behind `advancedOpen`; `.iwr-setting__control` forced `width: 100%` | Render 4 flat iOS inset groups on mobile; scope `.iwr-setting--switch` to keep Switch flush right | `settings.test.tsx`, `autoSoftKeyboard.test.tsx` | Fixed |
