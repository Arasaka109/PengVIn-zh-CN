# PengVIn 简体中文版

**简体中文** | [English（上游原版说明）](https://github.com/Arasaka109/PengVIn-zh-CN/blob/main/README.md)

这是 [PengVIn](https://app.radicle.xyz/nodes/seed.radicle.garden/rad:z2K8fticzSEZb5PF9YDFk2GHY3V3b) 的简体中文分支。启动器、安装程序和游戏内 PengVIn 设置页都已汉化。

- 对应官方版本：稳定版 PengVIn 0.3.2（commit `789ee140fe5e85ee299466309e2036eb356c01b4`）；Nightly 版见 `unstable` 分支
- 许可证：与上游相同，GPL-3.0-or-later（见 `LICENSE`）

## 改了什么

| 文件 | 作用 |
|---|---|
| `crates/pengvin-gui/translations/zh_CN.po` | 启动器和安装程序的中文词表（2920 条，全部译完） |
| `apps/pengvin/src/pengvin_menu/translations/zh_CN.po` | 游戏内设置页独有的文字（160 条） |
| `apps/pengvin/src/pengvin_menu/lang.rs` | 游戏内设置页的翻译查找 |
| `apps/pengvin/src/pengvin_menu/page.rs` 等 | 把游戏内设置页的标题、说明、选项接入翻译 |

上游已经自带语言系统（gettext `.po` 词表），启动器部分只是新增了一个 `zh_CN.po`。游戏内设置页上游还没有翻译，由本分支补上。

## 使用方法

### 方法一：在启动器里切换更新源（推荐）

1. 打开 PengVIn 启动器，进入「设置 → 更新」。
2. 「更新源」选 **GitHub**。
3. 地址填 `https://github.com/Arasaka109/PengVIn-zh-CN`。
4. 「更新通道」选 **稳定版**（本仓库 `main` 分支，对应官方正式版）或 **Nightly**（本仓库 `unstable` 分支，对应官方 Nightly）。
5. 点「更新并重启」，启动器会从本仓库拉取源码，构建并安装。

注意：来自自定义更新源的构建没有官方签名，启动器会提示。想换回官方版本时，把更新源改回 **Radicle** 再更新一次即可。

### 方法二：从源码构建

```bash
git clone https://github.com/Arasaka109/PengVIn-zh-CN.git
cd PengVIn-zh-CN
cargo build --release -p pengvin
./target/release/pengvin install
```

### 方法三：只用补丁

在 [Releases](https://github.com/Arasaka109/PengVIn-zh-CN/releases) 下载 `pengvin-zh-cn.patch`，打到对应版本的官方源码上：

```bash
git apply pengvin-zh-cn.patch
```

## 语言切换

- 启动器的语言菜单里选「简体中文」。游戏内设置页跟随启动器的选择。
- 选「系统语言」时，系统语言以 `zh` 开头就显示中文。

## 尚未汉化

- 游戏内设置页里由程序拼出来的动态文字，如 `Current: …`。
- 游戏内存档页底部按键提示（Load / Rename / Delete / Save / Start）和模组热键页。
- 模组自带的名称和描述，以及实验服务器下发的实验名称。

欢迎提交 Issue 或 Pull Request。
