# Windows 构建指南

## 构建环境

- Windows 10/11 和 Rust 稳定版。工作区声明的最低 Rust 版本为 1.88。
- Visual Studio Build Tools 的 C++ 桌面开发工具及 Windows SDK。构建 ARM64 时还需对应的 ARM64 MSVC 工具。
- 首次构建需要访问 Cargo 依赖源和 GitHub 上的 gpui-kit。工作区的 .cargo/config.toml 配置了 crates.io 镜像。

## 检查、构建和测试

在仓库根目录执行，以下各行可单独运行。

```powershell
cargo check --locked --workspace
cargo build --locked --release -p sap-login-manager-gpui
cargo test --locked --workspace --release
```

x64 工具链默认将 EXE 输出到 target/release/sap-login-manager-gpui.exe。指定其他目标时，先用 rustup target add 安装对应目标，再给 Cargo 指定 --target。

| 架构 | Rust 目标 | 显式指定目标时的产物目录 |
| --- | --- | --- |
| x64 | x86_64-pc-windows-msvc | target/x86_64-pc-windows-msvc/release/ |
| x86 | i686-pc-windows-msvc | target/i686-pc-windows-msvc/release/ |
| ARM64 | aarch64-pc-windows-msvc | target/aarch64-pc-windows-msvc/release/ |

仓库根目录的 build-gpui.ps1 是本机构建辅助脚本，按脚本内的路径查找工具链。标准 Rust 安装可直接使用上面的 Cargo 命令。

## 编译 x64 安装包

需要 Inno Setup 6 和简体中文语言文件 ChineseSimplified.isl。先用 x64 工具链构建 Release EXE，再在仓库根目录运行以下命令。若工具或语言文件位于其他位置，修改开头的路径。

```powershell
$ErrorActionPreference = 'Stop'
$innoRoot = [Environment]::GetFolderPath('ProgramFilesX86')
$innoDir = Join-Path $innoRoot 'Inno Setup 6'
$compiler = (Resolve-Path -LiteralPath (Join-Path $innoDir 'ISCC.exe')).Path
$chinese = (Resolve-Path -LiteralPath (Join-Path $innoDir 'Languages\ChineseSimplified.isl')).Path
$releaseExe = (Resolve-Path -LiteralPath 'target/release/sap-login-manager-gpui.exe').Path
$manifest = Get-Content -LiteralPath 'Cargo.toml' -Raw
$versionMatch = [regex]::Match($manifest, '(?m)^version\s*=\s*"([^"\r\n]+)"')
if (-not $versionMatch.Success) { throw 'Cargo.toml 缺少工作区版本。' }
$appVersion = $versionMatch.Groups[1].Value
$output = Join-Path (Get-Location).Path 'target\installer'
& $compiler "/DAppVersion=$appVersion" "/DReleaseExe=$releaseExe" "/DChineseMessages=$chinese" "/O$output" 'packaging\SAPLoginManager.iss'
if ($LASTEXITCODE -ne 0) { throw "安装包编译失败，退出码 $LASTEXITCODE" }
```

安装包输出到 target/installer/，随包附使用说明和连接配置示例。GitHub Actions 支持手动构建便携版和 x64 安装包。推送 v* 标签时，两种包都会加入 Release 草稿。 [工作流](../.github/workflows/build-gpui.yml)

界面使用 GPUI 和 gpui-kit。vendor/ 中的 gpui-pre-windows 与 rustix 是工作区使用的本地补丁。项目和第三方许可证随源码分发。 [gpui-kit](https://github.com/longbridge/gpui-component) · [项目许可证](../LICENSE)

## Win7 测试版

测试版位于 legacy/win7，使用独立的 Cargo 清单，复用主工作区的 SAP 启动模块。在仓库根目录执行以下命令可运行本机目标的单元测试。

```powershell
cargo test --locked --manifest-path legacy/win7/Cargo.toml
```
