# Starling 26.4 合流工程指南

> 目标：把 Starling 的安卓壳（启动器 + APK 打包）合流到 26.4 代码基座上，产出 Starling 26.4。
> 本文记录 2026-12-26 已打通的全部路径、已验证的材料、当前卡点与推荐路线。
> 验收报告见 [26.4-PORT-REPORT.md](../26.4-PORT-REPORT.md)。

## 一、已就绪的材料（全部可直接使用）

| 材料 | 位置 / 产物 | 说明 |
|---|---|---|
| 26.4 代码基座 | 本仓库 main（`808c6cb`） | 293 套件 / 20338 测试全绿（Kaggle 云端干净构建验证） |
| 26.4 移植补丁 | `port-26.4.patch`（Release 资产） | 上游 26.3→26.4 的全部代码改动（75 文件，+2294/−948），含版本钉住、协议 778、X25519 登录、包 ID 平移 |
| 安卓交叉编译脚本 | `build_so.sh`（Release 资产） | NDK r27c + `-Zbuild-std` 的完整环境（aarch64-linux-android，`--profile fast -p horizon-android`） |
| APK 重打包脚本 | `package_apk.sh`（Release 资产） | 换 `libhorizon_android.so` → 改 `pack.mcmeta`（资源包格式 97→**104**）→ zipalign → apksigner 签名 |
| 签名流程 | `starling-264.keystore` 生成命令 | 自签名（换签名后覆盖安装需先卸载，与官方汉化版一致） |
| third_party 对齐结论 | 本文第三节 | starling 的 wgpu-hal/naga/libmimalloc-sys fork 与上游 26.4 **逐字节一致**；需要额外引入 winit、android-activity 两个 fork |

## 二、两条合流路线的实测结论

### 路线 A：把 26.4 补丁打到 starling 树（实测推进到一半）

starling 树（`starling-client/starling` main，钉 26.3）没有跟进上游提交（历史独立），基点比上游 26.3 早期。实测：

- 26.4 补丁覆盖的 75 个文件中：**50 个可干净应用**（含 horizon-protocol 大部分、port-pack、world 等），已全部应用；
- 24 个文件需三方合并（基线=上游 26.3 / ours=starling / theirs=26.4），已完成自动+手工合并；
- 卡点：`horizon-client/src/net.rs` —— starling 与上游 26.3 差 2955 行（他们砍掉了 `Reached` 状态机等），26.4 的 X25519 登录逻辑（`hello.should_authenticate` 分支、`ApplyOptions`、`ServerKey`）需要按 starling 的函数结构重放，拼接近 600 行；
- starling 的 `horizon-protocol` 与上游 26.3 亦有 120 处文件级差异（砍掉的 examples + adapter 实质差异），补丁不能盲打。

**结论**：可行但等于在 starling 基座上重做一遍协议移植；net.rs 等客户端登录链路需要人工对齐（数天级人工）。

### 路线 B：把 starling 安卓壳移植到 26.4 基座（实测推进到编译错误清单）

已完成的搬运（全部在本仓库工作区可见，可复用）：

1. `third_party/`：winit、android-activity（starling fork，NativeActivity 线程栈带 wasm guest stack）已拷入并接入 `[patch.crates-io]`；wgpu-hal/naga/libmimalloc-sys 上游本就有；
2. `crates/horizon-android`（cdylib 入口，`[lib] path = "../horizon-client/src/android_lib.rs"`）已拷入并注册 workspace；
3. `crates/horizon-client/src/android*.rs`（android.rs、android_lib.rs、android_control_{assets,keyboard,text,theme,ui}.rs）已拷入；
4. `lib.rs` 补了 `#[cfg(target_os = "android")] pub mod android;` + `ha_launcher`/`entry`/`diagnostics` 模块声明；
5. `horizon-client/Cargo.toml` 补了 android target 依赖（jni 0.21、starling-account、url）；
6. host 侧 `cargo check -p horizon-android` 通过（host 上 android cfg 关闭，cdylib 为空）；
7. Android 交叉编译环境实测可用：NDK r27c 编译推进到 horizon-client 无环境问题。

**卡点**：`cargo build --target aarch64-linux-android -p horizon-android` 在 horizon-client 报 **597 个编译错误**，分布：

| 模块 | 错误数 | 性质 |
|---|---|---|
| `ha_launcher/*`（starling 启动器 UI，launcher_pages/login/wardrobe 等） | ~550 | 依赖 starling fork 的 Ui 绘制 DSL（`Ui::rounded/text/border/set_clip/fit_text/icon/stroke_rounded` 等在 26.4 的 `ui_theme.rs` 中私有化或缺失）+ `image` crate 依赖缺失 + `starling-catalog`/`accounts` 模块缺失 |
| `android.rs` | ~25 | 引用 starling fork 的 `android_display`、`gpu_drivers`、`gamepad::android`、`input_mode`（26.4 基座没有的模块） |

**结论**：android.rs 与 ha_launcher 深度耦合（启动器是进程主入口，`ha_launcher::start` 决定进游戏还是启动器），无法绕过。修复面 = starling fork 的 `ui_theme.rs`（与 26.4 差 394 行，方法可见性 + 新增 DSL 方法）+ `android_display`/`gpu_drivers` 等 4 个 fork 模块 + 60 万行 android_control UI 的 API 对齐。**这是 starling 官方 0.9.0→26.4 的版本适配工程本体，不是一次性会话能负责任完成的**——即使编译修通，触控/主题/账户流程的行为没有任何测试保障。

## 三、third_party fork 清单（APK 构建必需）

| fork | starling 的用途 | 与 26.4 基座关系 |
|---|---|---|
| `third_party/wgpu-hal` | GLSL/适配器修复 | 与上游 26.4 **一致**（上游已吸收） |
| `third_party/naga` | GLSL 前端修复 | 一致 |
| `third_party/libmimalloc-sys` | POPCNT 修复 | 一致 |
| `third_party/winit` | Android NativeActivity | 需引入（已拷入） |
| `third_party/android-activity` | NativeActivity 线程栈放大（wasm mod 需要） | 需引入（已拷入） |
| `third_party/libadrenotools` | Adreno GPU 驱动工具 | 需引入（已拷入） |

## 四、APK 打包要点（脚本已验证到打包步骤）

1. **换库**：`lib/arm64-v8a/libhorizon_android.so`（约 136MB）——26.4 构建产物同路径同 ABI（JNI 入口 `starling_on_create`/`android_main` 由 android_lib.rs 提供，签名级稳定）；
2. **`assets/lowbudget.zip`**：内含 `pack.mcmeta`（`pack_format` 97 → **104**，26.4 资源包）、`assets/minecraft/lang/zh_cn.json`（26.3 的 12.9 万字节翻译，26.4 新内容的译名缺失但基础可用）、中文字体 `zh.ttf`、UI 纹理；
3. **游戏语言文件**（`zh_cn.json` 给 horizon-client）编译进 `.so`（`include_str`），不在 APK assets——26.4 基座默认英文，中文需在合流后放 `crates/horizon-client/assets/horizon/lang/zh_cn.json` 重编；
4. 字体：APK 内 `assets/diagnostic-fonts/`（Geist）+ lowbudget 的 zh.ttf 已带，无需另下；
5. **签名**：自签名 keystore（Release 资产含生成命令）；与官方汉化版签名不同，覆盖安装前需卸载；
6. `zipalign -f -p 4` + `apksigner sign`（build-tools r34，`apksigner.jar` 用 JDK 25 跑）。

## 五、推荐路线（给后续会话/官方）

**路线 B（壳层移植到 26.4 基座）是正确方向**，理由：
- 26.4 基座有 20338 个测试的保障，协议层是**验证过**的；
- 壳层移植的错误全部是**编译期**错误（编译器驱动，修一个少一个）；
- 路线 A 要在无测试保障的老基座上重放协议移植，行为风险不可控。

推荐步骤（预计 2-4 个专注工作日）：
1. 修 `ui_theme.rs`：把 starling fork 的 pub DSL 方法（rounded/text/border/set_clip/fit_text/icon/stroke_rounded/measure/centered_fit/clip_rect 等）合入 26.4 版（394 行 diff，方法级合并）；
2. 引入 starling fork 的 `android_display`、`gpu_drivers`、`gamepad` android 支持、`input_mode`、`accounts`、`starling-catalog` 模块；
3. 补 `image` 等 ha_launcher 依赖；
4. `cargo build --target aarch64-linux-android -p horizon-android` 清零 → 按第四节打包；
5. 行为验收：启动器各页 + 进游戏 + 连 26.4 服务器（协议层已被 20338 测试覆盖）+ LAN 联机。

## 六、已知的运行时风险（合流后验收清单）

- JNI ABI：`starling_on_create` 等入口签名稳定，但 starling APK 的 Java 层（launcher/ 工程）调用 `.so` 的 native 方法清单需逐一对齐；
- registry/资源导出：26.4 新方块（脆冰、冰锥等）需要 26.4 客户端资源导出后按上游内容管线注册，未知方块按普通方块回退；
- `ha_launcher` 的账户流程依赖 `starling-account`（微软登录）——26.4 下未验证；
- wasm mod 栈：依赖 third_party/android-activity 的 fork（已带）。

## 七、环境速查

```bash
# NDK r27c (linux, ~2G 解压后)
curl -LO https://dl.google.com/android/repository/android-ndk-r27c-linux.zip
rustup target add aarch64-linux-android && rustup component add rust-src
# base APK（换库的壳）
# https://github.com/wenrongxx/starling-zh-cn/releases/download/v0.9.0-zh-cn.21/starling-0.9.0-arm64-v8a-zh-cn-built-r38.apk
# build-tools（zipalign/apksigner）
curl -LO https://dl.google.com/android/repository/build-tools_r34-linux.zip
```

交叉编译环境变量见 `build_so.sh`；打包见 `package_apk.sh`。
