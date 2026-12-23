# NSH NAS

Windows 端局域网文件共享应用：FTP 服务 + mDNS 自动发现，界面用 shadcn-nsh 组件，支持浅色 / 深色 / 跟随系统主题。

采用 **mixed 模式**：TSX 负责界面（`App.tsx`），Rust 负责系统服务（`ext/nas-native/`，作为本地 nshm 模块导出给 TSX）。

## 功能

- **FTP 服务**：被动模式（PASV/EPSV）、目录浏览、上传下载删除、访问密码认证、防目录穿越
- **多分享目录**：通过系统文件夹选择器添加多个目录，FTP 根目录下以文件夹名呈现
- **mDNS 自动发现**：广播 `_nasapp._tcp.local.`，浏览局域网设备并标出本机
- **ZeroTier 虚拟网（M5）**：内置 libzt 用户态栈，输入 16 位网络 ID 加入 ZeroTier 网络；FTP 同时监听物理网与虚拟 IP，实现双网访问
- **Windows SMB 共享（M6）**：通过 netapi32 把分享目录发布为系统文件共享；SMB 同时支持物理网与 ZeroTier 虚拟网——虚拟网侧在 libzt 虚拟 IP:445 上做 TCP 透明代理转发到本机系统 SMB。非管理员运行时点开启会弹确认框，确认后通过 UAC 以管理员身份重启应用并自动开启 SMB（Windows 无法原地提权）；安卓端虚拟网 SMB 需 Root 另议
- **主题切换**：跟随系统 / 浅色 / 深色，偏好持久化
- **运行日志**：服务状态与错误实时显示

## 开发

```sh
nsh check                    # Rust cargo check + TSX 类型检查
nsh build                    # 打包 TSX，检查警告
nsh test                     # Rust 单元测试 + App.test.tsx 无界面测试
nsh run                      # 运行（Rust 改动会重启；TSX 热更新）
nsh package --target windows # 打包 Windows 应用
```

首次拉取 `shadcn-nsh` 依赖或打包需要网络；本机通过 `127.0.0.1:8080` 代理访问 GitHub 与 crates.io。构建时若代理不稳定可加 `CARGO_NET_OFFLINE=true` 使用本地缓存。

## 结构

```
App.tsx                  TSX 界面（shadcn-nsh 组件 + 主题切换）
App.test.tsx             无界面测试
theme.json               shadcn-nsh 主题令牌（明暗两套）
nsh.json                 应用清单：appearance=system、theme、依赖
ext/nas-native/          Rust nshm 模块（nas-native）
  src/lib.rs             #[module] Nas：暴露给 TSX 的 API
  src/config.rs          配置持久化（%APPDATA%\NSH-NAS\config.json）
  src/ftp.rs             轻量 FTP 服务端（多目录映射，FtpNet 抽象）
  src/zt.rs              libzt FFI 与虚拟网 FTP（复用 FTP 命令逻辑）
  src/smb.rs             Windows 系统 SMB 共享管理（netapi32 FFI）
  src/discovery.rs       mDNS 注册与浏览
  src/netif.rs           网卡枚举
  src/service.rs         服务编排与事件汇聚
  build.rs               链接 native/win-x64/zt.lib
  native/win-x64/zt.lib  libzt Windows x64 Release 静态库（19MB）
  native/include/        ZeroTierSockets.h
```

### libzt 原生库（Windows x64）

`zt.lib` 由 `zerotier/libzt` 源码（含 ZeroTierOne 子模块）用 VS 2026 的 CMake + Ninja 编译（`-DBUILD_HOST=1 -DZTS_DISABLE_CENTRAL_API=1`，Release x64），`INCLUDE` 需补 `ext/ZeroTierOne/ext`（nlohmann/json.hpp）。源码构建目录在 `D:\codes\libzt`（项目外）。重新编译命令见工作日志。

ZeroTier 节点身份与配置存储在 `%APPDATA%\NSH-NAS\zt-storage`。

## 配置

配置保存在 `%APPDATA%\NSH-NAS\config.json`（Windows）或 `~/.config/NSH-NAS/config.json`：
`instance_name`、`ftp_port`（默认 2121）、`share_dirs`、`ftp_enabled`、`mdns_enabled`、`username`、`password`、`appearance`、`zt_network_id`、`smb_enabled`。

外观偏好（跟随系统 / 浅色 / 深色）单独存在应用 Storage 的 `appearance` 键。

## 打包产物

`nsh package --target windows` 生成 `.nsh/out/NSH NAS/NSH NAS.exe` 及 `.nsh/out/NSH NAS.zip`。
生成安装包（setup.exe）需要安装 Inno Setup 6，然后重新打包或直接对 `.nsh/out/NSH NAS.iss` 运行 `ISCC.exe`。
