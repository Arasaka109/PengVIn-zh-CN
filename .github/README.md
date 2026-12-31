# PengVIn 简体中文版

**简体中文** | [English（上游原版说明）](https://github.com/Arasaka109/PengVIn-zh-CN/blob/main/README.md)

这是 [PengVIn](https://app.radicle.xyz/nodes/seed.radicle.garden/rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b) 的简体中文分支。启动器、安装程序和游戏内 PengVIn 设置页都已汉化。

- 对应官方版本：正式版 PengVIn 0.3.3（commit `7bc48e712584ed610b51fb45be48e940a2a0d58b`）；Nightly 版见 `unstable` 分支
- 许可证：与上游相同，GPL-3.0-or-later（见 `LICENSE`）

## 本版汉化更新

- 对应官方 12-31 的 0.3.3，跟进新增的安装和更新文字。
- 新增 153 条启动器报错提示的中文。
- 游戏内设置页补上分区标题、手柄按键映射说明、带 * 的画质选项、帧生成暂停提示和确认框「否」的中文。
- 以官方译文为准，只补官方缺少的文字。

## 改了什么

| 文件 | 作用 |
|---|---|
| `crates/pengvin-gui/translations/zh_CN.po` | 启动器和安装程序的中文词表：官方译文，补上官方缺的 |
| `apps/pengvin/src/pengvin_menu/page/zh.rs` | 游戏内设置页的中文词表：官方文件，补上官方缺的 |
| `apps/pengvin/src/gui/bindings.rs`、`apps/pengvin/src/pengvin_menu/shared.rs` 等 | 让按键绑定的动作名称和垂直同步提示也能翻译 |
| `crates/pengvin-gui/translations/pengvin.pot` | 词表模板，加上了上面这些新文字 |

官方从 0.3.3 起自带简体中文（译文取自本分支）。本分支以官方译文为准，只补官方还缺的文字。

## 使用方法

### 方法一：在启动器里切换更新源（推荐，适合第一次用Linux的小白）

1. 打开 PengVIn 启动器，进入「设置 → 更新」。
2. 「更新源」选 **GitHub**。
3. 地址填 `https://github.com/Arasaka109/PengVIn-zh-CN`。
4. 「更新通道」选 **稳定版**（本仓库 `main` 分支，对应官方正式版）或 **Nightly**（本仓库 `unstable` 分支，对应官方 Nightly）。
5. 点「更新并重启」，启动器会从本仓库拉取源码，构建并安装。

注意：来自自定义更新源的构建没有官方签名，启动器会提示。想换回官方版本时，把更新源改回 **默认** 再更新一次即可。

### 方法二：从源码构建

```bash
git clone https://github.com/Arasaka109/PengVIn-zh-CN.git
cd PengVIn-zh-CN
cargo build --release -p pengvin
./target/release/pengvin install
```

### 方法三：从release下载补丁

在 [Releases](https://github.com/Arasaka109/PengVIn-zh-CN/releases) 下载 `pengvin-zh-cn.patch`，打到对应版本的官方源码上：

```bash
git apply pengvin-zh-cn.patch
```

## 语言切换

- 启动器的语言菜单里选「简体中文」。游戏内设置页跟随启动器的选择。
- 选「系统语言」时，系统语言以 `zh` 开头就显示中文。

