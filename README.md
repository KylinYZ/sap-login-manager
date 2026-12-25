# SAP 登录管理器

SAP 登录管理器是一款 Windows 桌面工具，用于管理 SAP 连接和登录凭据，并调用本机 SAP GUI 登录。本仓库维护 Rust + GPUI 版。

## 快速开始

1. 在发布页选择 Windows 安装包或与你的电脑架构匹配的便携版。也可从源码构建。 [发布页](https://github.com/KylinYZ/sap-login-manager/releases) · [构建指南](gpui-version/docs/BUILDING.md)
2. 安装版从开始菜单启动，便携版将 EXE 放在可写目录后运行。首次打开时按提示设置主密码。
3. 选择「从本机 SAP GUI 获取」，勾选连接并补齐登录信息，再在列表中点「登录」。目标电脑需安装 SAP GUI 并能访问目标系统。

## 主要功能

- 手动添加、搜索和分组管理 SAP 连接，支持单条和批量登录。
- 导入本机 SAP Logon 连接或指向 `sapshcut.exe` 的 Windows 快捷方式。
- 使用 `.sapconfig` 分享连接配置，接收者导入后填写自己的账号信息。
- 用主密码保护本地凭据，支持手动锁定和剪贴板自动清空。关窗后从托盘恢复可继续使用当前会话。

安装、导入、登录、备份和迁移见[使用说明](gpui-version/docs/USAGE.md)。界面与后端源码分别位于 `gpui-version/app` 和 `gpui-version/backend`。

本项目基于上游 SAP Login Manager 继续维护，按 MIT 许可证发布。 [上游项目](https://github.com/sfhzyq/SAP-Login-Manager) · [许可证](LICENSE) · [问题反馈](https://github.com/KylinYZ/sap-login-manager/issues)
