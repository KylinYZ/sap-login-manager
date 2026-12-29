<p align="center">
  <img src="app/icons/login-manager-v2.png" width="88" alt="SAP 登录管理器图标">
</p>

<h1 align="center">SAP 登录管理器</h1>

<p align="center">在 Windows 上集中管理 SAP 系统、集团和账号，随时唤起常用连接，双击即可通过 SAP GUI 登录。</p>

<p align="center">
  <a href="https://github.com/KylinYZ/sap-login-manager/releases/latest"><strong>下载最新版</strong></a> ·
  <a href="docs/USAGE.md">使用说明</a> ·
  <a href="docs/BUILDING.md">构建指南</a> ·
  <a href="https://github.com/KylinYZ/sap-login-manager/issues">问题反馈</a>
</p>

## 快速登录

应用运行并解锁后，在任意窗口按 <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>S</kbd>，就能看到常用连接。核对环境、集团和账号，双击目标连接即可登录。也可以用 <kbd>↑</kbd> <kbd>↓</kbd> 选择，按 <kbd>Enter</kbd> 登录，按 <kbd>Esc</kbd> 关闭列表。

- **调整顺序**　在主窗口右键点击常用连接，选择「置顶」或「收藏」。快速登录优先排列置顶、收藏的连接，再按登录次数和最近登录时间排序。
- **精简列表**　在完全模式下，右键点击低频连接，选择「在精简模式隐藏」。快速登录和精简模式共用这项设置。
- **设置热键**　打开「设置 → 窗口 → 全局唤起快捷键」更换或关闭组合键。开机自启和最小化到托盘也在「窗口」分组中。

## 从安装到第一次登录

在 Windows 10 或 11 上，先打开 **SAP Logon**，确认本机已安装 SAP GUI，且能访问目标系统。然后从发布页的 **Assets** 中选择适合你的版本。[查看所有版本](https://github.com/KylinYZ/sap-login-manager/releases)

| 版本 | 下载与启动 | 个人数据目录 |
| --- | --- | --- |
| 安装版 | 运行 `*-Setup.exe`，安装后从开始菜单启动 | `%LOCALAPPDATA%\SAPLoginManager\data` |
| 便携版 | 将 `*-Portable.zip` 解压到当前用户可写的独立目录，运行其中的 EXE | 程序所在目录下的 `data` 文件夹 |

1. **设置主密码。** 首次启动时设置至少 6 位的主密码，用于解锁本机保存的凭据。请妥善保管，应用无法找回主密码。
2. **导入连接。** 点击「从本机 SAP GUI 获取」，勾选要使用的系统并确认导入。也可以按 `Ctrl+N` 手动添加。
3. **补齐登录信息。** 核对系统、三位集团编号和登录语言，填写自己的账号和密码。使用 SNC/SSO 时，按组织提供的配置填写。
4. **验证登录。** 先选一条测试环境的连接，点击「登录」。在 SAP GUI 中确认实际登录的系统、集团和账号。

## 管理多个系统和账号

通过主窗口的「⋯」菜单切换模式。**精简模式**适合日常登录，**完全模式**提供分组管理、环境筛选和批量操作。

| 要做的事 | 操作 |
| --- | --- |
| 区分同名系统 | 为连接设置显示名称和图标字符，标注生产、测试、开发等环境。登录前核对账号和集团。 |
| 搜索测试系统 | 在完全模式按 `Ctrl+F`，输入 `env:测试 财务`，查找测试环境中匹配“财务”的连接。也可以直接搜索系统 ID、账号或集团。 |
| 按分组和环境筛选 | 输入 `grp:采购 env:开发`，查找分组名称含“采购”的开发环境连接。搜索会同时应用当前的分组和环境筛选。 |
| 一次打开多个系统 | 勾选连接后点击「批量登录」。在「设置 → 登录」调整启动间隔。每个系统的认证结果以 SAP GUI 为准。 |
| 导入 Windows 快捷方式 | 选择「⋯ → 添加连接 → 导入快捷方式」，打开指向 `sapshcut.exe` 的 `.lnk` 文件，核对预览后导入并补填密码。 |
| 导入 BAT/CMD 脚本 | 选择「⋯ → 添加连接 → 导入 BAT 脚本」，核对脚本中的 `sapshcut` 登录参数后导入。 |

### 常用快捷键

| 快捷键 | 操作 |
| --- | --- |
| `Ctrl+Shift+S` | 全局唤起快速登录。应用锁定时先打开解锁页 |
| `Ctrl+K` | 打开快速登录，搜索连接后按 Enter 登录 |
| `Ctrl+F` | 聚焦连接列表的搜索框 |
| `Ctrl+N` | 新增连接 |
| `Ctrl+L` | 锁定应用，再次查看凭据时需输入主密码 |

## 共享连接与备份数据

**给同事分享连接。** 勾选连接，点击「导出连接配置」生成 `.sapconfig`。接收者通过「导入连接配置」预览并导入，再填写自己的账号信息。文件包含系统地址和集团等参数，请按组织规定分享。[查看虚构数据示例](packaging/example.sapconfig)

**订阅事业部连接清单。** 将每个事业部的 `.sapconfig` 放在各自的内网 HTTPS 直达地址，后续替换文件时保留同一条连接的 `id`。用户在「设置 → 连接更新」保存地址，解锁后会自动检查，也可以在「设置 → 连接更新」手动检查。预览时勾选要应用的条目。本机别名、账号、密码、收藏和 SAP GUI 绑定会保留，清单中省略的条目仍保留在本机。

**缺少 SAP GUI 时下载安装包。** 在「设置 → SAP GUI 安装包下载地址」填写组织提供的 EXE、MSI 或 ZIP 的 HTTPS 直达地址。管理员也可以在事业部 `.sapconfig` 的顶层添加可选字段 `sapGuiDownloadUrl`，与 `connections` 同级。本机地址优先。一键登录找不到 SAP GUI，或在设置里点击「检测 SAP GUI」发现缺少安装时，用户可确认来源并选择保存位置，下载完成后自行安装。发布者应自行提供有权分发的安装包。

**检查程序更新。** 在「关于 → 程序更新」填写可信的 GitHub 或 Gitee 公开发布仓库主页，然后点击对应的检查按钮。发布者需在该仓库公开发布正式版，例如标签 `v1.8.3`。发现新版时可打开发布页选取安装包。现有 GitHub 源码仓库为私有仓库，对普通用户分发时可填写公开发布镜像。

**换电脑或升级。** 通过「⋯ → 退出」或托盘菜单完全退出应用，备份整个 `data` 目录。从便携版切换到安装版时，先备份两边的数据，再按迁移步骤操作。打开原有凭据库需要原主密码。[备份与迁移步骤](docs/USAGE.md#备份和迁移个人数据)

> [!WARNING]
> 个人备份导出的 JSON 和 BAT 文件可能包含明文密码。请存放在受控位置，避免上传到代码仓库、附在问题反馈中或发给他人。

## 常见问题

<details>
<summary>快速登录里找不到某条连接，怎么恢复？</summary>

通过标题栏切换到完全模式，再找到目标连接，右键选择「在精简模式显示」，再打开快速登录列表。

</details>

<details>
<summary>默认快捷键已被占用怎么办？</summary>

打开「设置 → 窗口 → 全局唤起快捷键」，换用包含 Ctrl、Alt 或 Win 的其他组合键，例如 `Ctrl+Alt+F7`。也可以点击标题栏的「快速登录」按钮。

</details>

<details>
<summary>点击登录后，SAP GUI 没有启动怎么办？</summary>

先在 SAP Logon 中手动连接目标系统，检查网络和账号状态。如果应用未自动检测到 SAP GUI，在「设置 → 登录 → SAP GUI 安装路径」中填写安装目录或 `sapshcut.exe` 的完整路径。已有的 `saplogon.exe` 设置也能定位同目录下的 `sapshcut.exe`。

</details>

<details>
<summary>关闭窗口后，为什么再次打开还能看到连接？</summary>

点击右上角的 × 会收起窗口并保留当前会话。离开电脑前按 `Ctrl+L` 锁定应用。需要结束进程时，从「⋯」或托盘菜单选择「退出」。

如果常用复制密码功能，可在「设置 → 安全 → 剪贴板自动清空」中选择清空时间。

</details>

<details>
<summary>升级后又提示设置主密码，原来的连接在哪里？</summary>

先确认当前 Windows 用户和新旧版本的运行方式。安装版按 Windows 用户保存数据，便携版从原 EXE 旁的 `data` 目录读取。找到原来的 `store.json` 后，先备份整个目录，再按迁移步骤恢复。

</details>

## 源码与许可

仓库根目录是 Rust + GPUI 桌面版的 Cargo 工作区。`app` 包含界面与 Windows 集成，`backend` 负责连接管理、凭据存储和 SAP 调用。[桌面端源码](app) · [后端源码](backend) · [Windows 构建指南](docs/BUILDING.md)

Windows 安装器配置在 [packaging/](packaging)，依赖补丁在 [vendor/](vendor)，Win7 测试版源码在 [legacy/win7/](legacy/win7)。

项目基于上游 SAP Login Manager 继续维护，采用 MIT 许可证。[上游项目](https://github.com/sfhzyq/SAP-Login-Manager) · [许可证](LICENSE)
