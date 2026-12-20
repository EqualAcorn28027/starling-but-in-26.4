# starling-but-in-26.4

**Minecraft 26.4（协议 778，"至深寒意"）的 Rust 重写版移植。**

本仓库基于 [horizon-rust/horizon](https://github.com/horizon-rust/horizon)（上游钉住 26.3），按照上游自己的版本移植管线（`tools/version_port.py`）把整个项目移植到 **Minecraft 26.4**。原版 README 见 [README-UPSTREAM.md](README-UPSTREAM.md)。

> 铁律：**反编译的原版 Java 代码就是规范（vanilla is the spec）**。每个行为、每个字段、每张生成表都对齐 26.4 的真实实现。

---

## 这是什么

| | |
|---|---|
| 上游 | [horizon-rust/horizon](https://github.com/horizon-rust/horizon) — 用 Rust 从零重写的 Minecraft |
| 本仓库 | 同一项目移植到 **Minecraft 26.4 / 协议 778** |
| 用途 | [Starling 安卓汉化版](https://github.com/wenrongxx/starling-zh-cn)（安卓端 Horizon 启动器）的 26.4 代码基座 |
| 许可 | 沿用上游 **LGPL-3.0**（见 [LICENSE](LICENSE) 与 [LICENSES/](LICENSES/)） |

## 26.4 移植做了什么

### 1. 登录协议全面重写（26.4 最大变化）
- **X25519 + HKDF-SHA256 密钥协商**取代 RSA-1024 + verify token：服务器公钥 X.509 SPKI 编解码、方向性密钥派生（`a_to_b`/`b_to_a`/`authenticate`/`verify`）、完整性摘要 Base32hex、`java.util.Random` LCG 的 IV 生成全部逐位复刻
- 登录阶段**显式协商**：新增 `apply_options` / `options_applied` 包（位 0=加密、位 1=压缩），`login_finished` 增加 session id + connection options
- AES/CFB8 流密码改为**每方向独立密钥 + IV**，客户端按 `setInboundEncryptionKey` → ack → `setOutboundEncryptionKey` 时序分侧开启

### 2. 协议 778 wire 层
- 新增 play clientbound `add_entity_motion`（id 2）→ **全部后续包 ID +1**，12 张版本适配表（1.20.2~26.2）共 1529 处更新
- 命令树移入 configuration 阶段（新增 configuration `commands`）
- `ClientIntentionPacket.host` 上限 255→1024；`transfer` 新增 properties map

### 3. 官方移植管线全部生成表已重新生成
用上游 `tools/version_port.py` 跑了 prepare + regen，6 张生成表全部落位（version 常量、packet ids、entity tracking、command suggestions、lan/vanilla command order），其中两个 Java parity oracle（命令解析/建议导出器）也移植到了 26.4 的新 API（`SuggestionContext` / `SuggestionBox` / `registerVanillaCommands`）。

### 4. 客户端全部登录链路
正版验证、LAN 房主、bots、代理服务器的 X25519 流程全部重写；旧版本（1.20.x~26.2）适配器级联翻译链修复落位。

## 已知遗留（诚实清单）

1. **旧版（≤1.20.6）服务器的 RSA 登录**无法端到端穿透（26.4 客户端只讲 X25519）——离线旧服不受影响，适配器会给明确警告
2. **行为模组（需要 JVM 的 jar）不能加载**；数据驱动的 jar（只含 `data/`+`assets/`）原生支持，数据包格式 121→129 升级已打通
3. 26.4 新内容的行为层（脆冰碎裂、冻尸 AI 等）等 26.4 资源导出后按原内容管线进入

## 构建

```bash
# 依赖：Rust stable（1.8x+），libudev-dev pkg-config（Linux）
git clone https://github.com/EqualAcorn28027/starling-but-in-26.4.git
cd starling-but-in-26.4
cargo build --release
cargo test --workspace -j 2   # 全量测试
```

## 验收报告

完整的移植工程报告（逐项对照反编译源码的移植说明、JVM 真值向量交叉验证、官方管线对照、遗留项）见 **[`26.4-PORT-REPORT.md`](26.4-PORT-REPORT.md)**。

## 致谢

- [EqualAcorn28027](https://github.com/EqualAcorn28027) 与 **GLM 5.3** 协作完成本次 26.4 移植——工程方向、验收标准与所有关键决策由人定，代码实现由双方共同完成
- [horizon-rust/horizon](https://github.com/horizon-rust/horizon) — 上游项目与移植管线
- [wenrongxx/starling-zh-cn](https://github.com/wenrongxx/starling-zh-cn) — 安卓汉化版（本仓库的最终交付目标）
- Mojang 的 Minecraft——反编译源码是本项目唯一的规范
