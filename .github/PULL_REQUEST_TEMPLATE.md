## Summary / 变更概述

<!-- Describe what this PR changes and why. / 请简述本次改动内容及原因。 -->

## Related Issue / 关联 Issue

Closes #

## Type of Change / 变更类型

- [ ] Bug fix / 问题修复
- [ ] New feature / 新特性
- [ ] Performance or video/input optimization / 性能或音视频/输入优化
- [ ] Refactor or cleanup / 重构或代码清理
- [ ] Documentation / 文档更新
- [ ] CI / Build / Packaging / 构建与发布配置

## Verification Run / 本地验证记录

<!-- Check all commands and OS targets you actually verified. / 请勾选实际运行通过的检查与平台。 -->

- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `pnpm typecheck`
- [ ] `pnpm test`
- [ ] `pnpm e2e`

Verified OS / Platform targets:
- [ ] Windows x64
- [ ] macOS (`arm64` / `x64`)
- [ ] Linux x64
- [ ] iOS / iPadOS
- [ ] Android
- [ ] Web Browser

## Security & Protocol Impact / 安全与协议影响

- [ ] No wire protocol or crypto changes / 不涉及二进制协议或密码学改动
- [ ] Wire protocol / crypto updated symmetrically in `crates/iwr-protocol` & `packages/protocol` (with updated test vectors / docs)
- [ ] Verified no credentials, private keys, or personal paths are included / 已确认不含密钥、凭证或个人路径
