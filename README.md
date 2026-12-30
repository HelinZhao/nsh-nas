# NSH NAS

Windows 端局域网文件共享应用：FTP 服务 + mDNS 自动发现。界面采用蓝灰语义主题与自有的 `src/ui.tsx` 组件层，基于 NSH 原生视图与 `nsh/base` 行为控件，不依赖 shadcn-nsh；支持浅色 / 深色 / 跟随系统主题。

采用 **mixed 模式**：TSX 负责界面（`App.tsx`），Rust 负责系统服务（`ext/nas-native/`，作为本地 nshm 模块导出给 TSX）。

## 功能

- **FTP 服务**：被动模式（PASV/EPSV）、目录浏览、上传下载删除、访问密码认证、防目录穿越
- **WebDAV 服务**：基于 HTTP/1.1 的 WebDAV（RFC 4918），支持 PROPFIND / GET / HEAD / PUT / DELETE / MKCOL / COPY / MOVE / LOCK / UNLOCK / OPTIONS 与 Range 断点续传；与 FTP 共用多目录映射、Basic 认证与 FTPS 自签证书（开启 FTPS 时 WebDAV 走 HTTPS）。默认端口 8080，可在“分享目录”页修改；物理网与 ZeroTier 虚拟网同时监听，浏览器或网盘客户端可直接连接
- **FTPS 传输加密**：安全页可开启显式 FTPS（`AUTH TLS` / `PBSZ` / `PROT P`），控制通道与被动数据通道均使用 TLS，明文登录会被拒绝；首次启用自动生成自签证书并显示 SHA-256 指纹，证书位于 `%APPDATA%\NSH-NAS\ftps\cert.pem`。物理网与 ZeroTier 虚拟网 FTP 共用同一套 FTPS 配置；本机地址或已知虚拟 IP 变化时会换发证书
- **多分享目录**：通过系统文件夹选择器添加多个目录，FTP 根目录下以文件夹名呈现
- **分享目录只读权限**：每个分享目录可独立切换「可写 / 只读」，只读对其下所有子目录与文件生效，禁止上传、修改、删除、新建与重命名（FTP 返回 550、WebDAV 返回 403；Windows SMB 共享权限设为只读且临时账号仅授 Read & Execute，Android 用户态 SMB 共享设为 `Access::Read`）。权限对所有访问者生效，变更后自动重启已运行的服务；配置保存在 `readonly_dirs`
- **分享目录操作**：每个分享目录提供“打开”按钮，直接调用系统文件资源管理器打开该目录；也支持移除
- **mDNS 自动发现**：广播 `_nasapp._tcp.local.`，浏览局域网设备并标出本机
- **ZeroTier 虚拟网（M5）**：内置 libzt 用户态栈，输入 16 位网络 ID 加入 ZeroTier 网络；FTP、SMB、WebDAV 与远程管理同时监听物理网与虚拟 IP，实现双网访问。启动时若 UDP 9993 已被官方 ZeroTier 客户端占用，内置节点自动切换至 19993 并记录日志提示
- **SMB 共享（M6）**：Windows 上通过 netapi32 把分享目录发布为系统文件共享；Android 上使用内置的纯 Rust 用户态 SMB2/3 服务端（`smb-server`），无需 Root，默认监听 `1445` 并提供与分享目录同名的 SMB 共享。Android 端需要先在“安全”页设置访问用户名和密码后才能开启，端口可在“分享目录”页修改。SMB 同时支持物理网与 ZeroTier 虚拟网：虚拟网侧在 libzt 虚拟 IP:445 上做 TCP 透明代理，转发到本机 SMB 服务（Windows 为系统 SMB，Android 为用户态 SMB）。Windows 非管理员运行时点开启会弹确认框，确认后通过 UAC 以管理员身份重启应用并自动开启 SMB。Windows 资源管理器默认只连 445 端口，Android 非标准端口需使用支持指定端口的 SMB 客户端
- **SMB 临时专用账号**：SMB 开启后可在“安全”页创建每次随机命名的本地临时账号，随机 20 位密码只保存在进程内存中，并通过 `icacls` 仅授予分享目录 Modify 权限（不加入管理员组）；界面展示用户名、密码及 SMB 连接地址。关闭 SMB/退出应用/下次启动时自动撤销目录权限并删除账号；异常强退遗留的账号与授权会在下次管理员启动时回收
- **局域网发现刷新**：mDNS 持续浏览并实时接收设备事件；应用每 10 秒主动重新查询一次，也可点击右上角“刷新局域网”立即查询
- **后台任务模式**：关闭主窗口后隐藏到系统托盘，FTP、mDNS、ZeroTier 与 SMB 服务继续运行；单击托盘图标或从托盘菜单恢复主窗口，托盘菜单可退出应用
- **开机自启**：设置页可切换 Windows 登录后的自动启动；使用 NSH 的系统启动项接口，状态以 Windows 实际设置为准
- **主题切换**：跟随系统 / 浅色 / 深色，偏好持久化
- **运行日志**：服务状态与错误实时显示；日志页占据右侧剩余高度并在内部滚动，支持鼠标拖选、全选与复制
- **远程管理界面（Web）**：在“安全”页设置访问用户名和密码后可开启远程管理服务（默认端口 8088），同时监听物理网与 ZeroTier 虚拟 IP。用 `nsh package --target web -o .nsh/web-out` 打包 Web 界面（独立输出到 `.nsh/web-out`，避免被 windows 打包覆盖），然后在「安全」页点「导入 Web 界面」选中产物目录 `.nsh/web-out/NSH NAS`，应用会自行把文件导入私有目录（Windows 与 Android 都无需 root / adb），导入即生效、重复导入即更新界面；也可手动放到 `%APPDATA%\NSH-NAS\web` 或在 `config.json` 中设 `admin_web_dir`。另一台设备的浏览器访问 `http://<NAS 的 IP>:8088/` 输入凭据即可复用同一套界面远程管理配置。所有 `/api/*` 要求 Basic Auth 且禁止匿名；远程客户端以缓存 + 300ms 轮询同步状态，本机界面也会每 300ms 比对配置，远程改动后自动同步（正在编辑的输入框不会被覆盖），本机专属能力（文件选择框、资源管理器、UAC 提权、导入界面）不通过远程暴露

## 开发

```sh
nsh check                    # Rust cargo check + TSX 类型检查
nsh build                    # 打包 TSX，检查警告
nsh test                     # Rust 单元测试 + App.test.tsx 无界面测试
nsh run                      # 运行（Rust 改动会重启；TSX 热更新）
nsh package --target windows # 打包 Windows 应用
nsh package --target linux   # 打包 Linux 应用（需 GTK 4.14+ / WebKitGTK 6.0 开发包）
nsh package --target macos   # 打包 macOS 应用（--sign - 可 ad hoc 签名）
nsh package --target ios     # 打包 iOS 应用（安装真机需 --sign + --profile）
nsh package --target android # 打包 Android APK
nsh package --target web -o .nsh/web-out # 打包 Web 静态站点到 .nsh/web-out（在安全页点“导入 Web 界面”导入 .nsh/web-out/NSH NAS）
```

各平台均由 `.github/workflows/build.yml` 自动打包并上传产物。除 Windows 与 Android 外，Linux / macOS / iOS 尚未编译 libzt 与系统 SMB 原生库，ZeroTier 虚拟网与 SMB 在这些平台走空实现（FTP / FTPS / WebDAV / mDNS / 远程管理仍可用）。

### Android 构建环境

需要 Android SDK、NDK、JDK 17 与 NSH CLI 的 `android` 运行时组件，并配置
`ANDROID_HOME`、`ANDROID_NDK_HOME`、`JAVA_HOME` 等环境变量。NDK 推荐
**r27c（27.2.12479018）**，与仓库内预编译的 `libzt.a` 工具链一致；CI 的
`android` job 即使用此版本。所需的 Rust 目标为
`aarch64-linux-android`、`armv7-linux-androideabi`、`x86_64-linux-android`。

```sh
nsh package --target android -o .nsh/out-android .
```

默认产出 `arm64-v8a` 与 `armeabi-v7a` 双 ABI APK。Android 的 libzt C API 静态库位于
`ext/nas-native/native/android-{arm64-v8a,armeabi-v7a,x86_64}/libzt.a`；
`build.rs` 会按 Rust 目标架构链接并启用真实的 ZeroTier 传输实现（源码与构建说明见
`ext/nas-native/native/README.md`）。

### Android 平台特性

- mDNS 启停时会通过 JNI 获取 `WifiManager.MulticastLock`，`nsh.json` 已声明
  `ACCESS_WIFI_STATE` / `CHANGE_WIFI_MULTICAST_STATE`。
- “添加分享目录”使用应用内目录浏览器：需在系统设置中为本应用开启 `MANAGE_EXTERNAL_STORAGE`
  （所有文件访问），授权后直接共享原目录，不经过 NSH 的复制式 SAF 选择器。目录浏览器会在
  “存储位置”中列出内部存储与已挂载的 SD 卡等外置卷（`/storage/*`），可跨卷直接选择目录。
- 用户态 SMB 服务在 `smb-server` 依赖下运行于独立 tokio 线程；关闭/重启时释放监听端口，
  保存新凭据后 FTP、WebDAV、SMB 与远程管理会统一自动重启。后台前台服务仍未接入。
- 实例名称默认取系统设备名（Windows 使用 `COMPUTERNAME`），旧版默认值 `NSH-NAS` 会自动迁移。
  Android 版暂不支持开机自启动和托盘后台模式，设置页会显示准确说明。

首次拉取 Rust 依赖或打包需要联网；网络受限时可加 `CARGO_NET_OFFLINE=true` 使用本地缓存离线构建。

## 结构

```
App.tsx                  TSX 界面：页面组合、状态与 Windows 集成
App.test.tsx             无界面测试
src/ui.tsx               自有 UI 层：按钮、卡片、输入、开关、状态标签
src/theme.ts             外观偏好恢复与主题切换
src/components/ThemeSwitcher.tsx  三态外观图标切换
icon.png                 1024×1024 应用图标（也用于窗口与托盘）
theme.json               蓝灰语义主题令牌（明暗两套）
nsh.json                 应用清单：appearance=system、theme、依赖
ext/nas-native/          Rust nshm 模块（nas-native）
  src/lib.rs             #[module] Nas：暴露给 TSX 的 API
  src/config.rs          配置持久化（%APPDATA%\NSH-NAS\config.json）
  src/ftp.rs             轻量 FTP/FTPS 服务端（多目录映射，FtpNet 抽象，AUTH TLS / PROT P）
  src/ftps.rs            自签证书生成、SAN/IP 变更换证、SHA-256 指纹与 rustls 配置
  src/webdav.rs          WebDAV 服务端（HTTP/1.1 + RFC 4918，DavNet 抽象，物理网与虚拟网共用）
  src/zt.rs              libzt FFI 与虚拟网 FTP（复用 FTP 命令逻辑）
  src/smb.rs             Windows 系统 SMB 共享管理（netapi32 FFI）
  src/smb_account.rs     SMB 临时账号、随机凭据、ACL 授权与自动清理
  src/smb_proxy.rs       平台无关的 SMB TCP 透明代理（双向转发 + 半关闭传播）
  src/smb_userspace.rs   Android 用户态 SMB2/3 服务端（smb-server + tokio，独立线程）
  src/discovery.rs       mDNS 注册与浏览
  src/netif.rs           网卡枚举
  src/service.rs         服务编排与事件汇聚
  build.rs               链接 native/win-x64/zt.lib
  native/win-x64/zt.lib  libzt Windows x64 Release 静态库（19MB）
  native/include/        ZeroTierSockets.h
```

### libzt 原生库（Windows x64）

`zt.lib` 由 `zerotier/libzt` 源码（含 ZeroTierOne 子模块）用 CMake + Ninja 编译（`-DBUILD_HOST=1 -DZTS_DISABLE_CENTRAL_API=1`，Release x64），`INCLUDE` 需补 `ext/ZeroTierOne/ext`（nlohmann/json.hpp）。源码构建目录放在项目外即可。

ZeroTier 节点身份与配置存储在 `%APPDATA%\NSH-NAS\zt-storage`。

## 配置

配置保存在 `%APPDATA%\NSH-NAS\config.json`（Windows）或 `~/.config/NSH-NAS/config.json`：
`instance_name`、`ftp_port`（默认 2121）、`share_dirs`、`readonly_dirs`（只读分享目录路径集合）、`ftp_enabled`、`mdns_enabled`、`username`、`password`、`appearance`、`zt_network_id`、`smb_enabled`、`background_mode`、`ftps_enabled`、`smb_temp_account`、`smb_port`（Windows 系统 SMB 445；Android 用户态 SMB 默认 1445）、`webdav_enabled`、`webdav_port`（默认 8080）、`admin_enabled`、`admin_port`（默认 8088）、`admin_web_dir`（Web 远程管理静态目录，空则默认 `%APPDATA%\NSH-NAS\web`）。

外观偏好（跟随系统 / 浅色 / 深色）单独存在应用 Storage 的 `appearance` 键。

## 打包产物

`nsh package --target windows` 生成 `.nsh/out/NSH NAS/NSH NAS.exe`、`.nsh/out/NSH NAS.zip`
及安装脚本 `.nsh/out/NSH NAS.iss`；安装 Inno Setup 6 后会自动编译出免管理员的
`NSH NAS-setup.exe`（开始菜单快捷方式、可在「已安装的应用」中卸载、原地升级）。

Linux 通过 `--format deb` / `rpm` / `appimage` 分别额外生成 `.deb`、`.rpm`、`.AppImage`（AppImage 需 `appimagetool`）；运行需 GTK 4 / Pango / WebKitGTK 6.0。
macOS 生成 `.app`（CI 用 `--sign -` ad hoc 签名，正式分发需 Developer ID 签名与公证）；
iOS 生成 `.app`（安装真机需本地 `--sign` 与 `--profile`）；Android 生成 `.apk`；Web 生成静态站点目录。

CI 在各平台打包后上传 artifact；推送 `v*` tag 时 `release` job 会精选各平台的原生安装包
（Windows `setup.exe` / zip，Linux `deb` / `rpm` / `AppImage` / tar.gz，Android `apk`，macOS / iOS / Web 的 zip），
统一按 `NSH-NAS-<tag>-<platform>` 命名发布到 GitHub Release。

## 许可证

本项目采用 [MIT 许可证](LICENSE)，详见 `LICENSE` 文件。
