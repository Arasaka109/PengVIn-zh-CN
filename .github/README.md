# PengVIn 简体中文版

**简体中文** | [English（上游原版说明）](https://github.com/Arasaka109/PengVIn-zh-CN/blob/main/README.md)

这是 [PengVIn](https://app.radicle.xyz/nodes/seed.radicle.garden/rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b) 0.3.1 的简体中文分支。启动器界面、游戏内 PengVIn 设置页、存档选择窗和着色器进度窗都已汉化。

- 对应官方版本：PengVIn 0.3.1（commit `2aba0df3a036603e61fdfbdd8408781f5c2bd4c9`）
- 许可证：与上游相同，GPL-3.0-or-later（见 `LICENSE`）
- 汉化改动只有一个提交，可以在提交记录里直接查看

## 使用方法

### 方法一：在启动器里切换更新源（推荐）

适合已经装好 PengVIn 的用户。

1. 打开 PengVIn 启动器，进入「设置 → 更新」。
2. 「更新源」选 **GitHub**。
3. 地址填 `https://github.com/Arasaka109/PengVIn-zh-CN`。
4. 「更新通道」选 **稳定版**（本仓库 `main` 分支，对应官方 0.3.1）。选 **Nightly** 会装到 `unstable` 分支的汉化版，对应官方 Nightly。
5. 点「更新并重启」，启动器会从本仓库拉取源码，构建并安装。

注意：来自自定义更新源的构建没有官方签名，启动器会提示“来自这里的更新没有签名”。想换回官方版本时，把更新源改回 **Radicle** 再更新一次即可。

### 方法二：从源码构建

```bash
git clone https://github.com/Arasaka109/PengVIn-zh-CN.git
cd PengVIn-zh-CN
cargo build --release -p pengvin
./target/release/pengvin install
```

### 方法三：只用补丁

在 [Releases](https://github.com/Arasaka109/PengVIn-zh-CN/releases) 下载 `pengvin-zh-cn.patch`，打到官方 0.3.1 源码上：

```bash
git apply pengvin-zh-cn.patch
```

## 语言切换

- 系统语言（`LC_ALL` / `LC_MESSAGES` / `LANG`）以 `zh` 开头时自动显示中文。
- 临时切回英文：`PENGVIN_LANG=en pengvin gui`，或 `PENGVIN_LANG=en pengvin run`。

## 实现方式

- 词表在 `apps/pengvin/src/gui/i18n.rs`，接入 PengVIn 自带的 `Locale` 接口（`Locale.t` / `lookup` / `fill`）。
- `crates/pengvin-gui/ui/*.slint` 里显示用的英文字面量都包上了 `Locale.t(...)`。用于逻辑判断的英文值保持原样。
- 游戏内菜单经 `apps/pengvin/src/pengvin_menu/page.rs` 的 `localize(...)` 翻译。
- 单元测试下翻译自动关闭，不影响原有测试。

## 尚未汉化

- Rust 代码动态拼出来的文字，如“56 minutes”“Loaded 9 hours ago”。
- 游戏内存档页底部按键提示（Load / Rename / Delete / Save / Start）和模组热键页。
- 模组自带的名称和描述。

欢迎提交 Issue 或 Pull Request。
