# TODO — NSH NAS 后续待办

## Android 用户态 SMB 本轮进度（2026-12-29）
- P0-P3 已完成：`smb-server 0.12.2` + tokio 独立线程，Android 用户态 SMB2/3 默认 1445，
  复用用户名/密码（留空匿名不可用，界面会提示去“安全”页设置），可改端口，状态/配置/远程管理字段已接入。
- 改密码后统一重启已运行的 FTP、WebDAV、Android SMB 及其 ZeroTier 代理；不重启 mDNS/ZeroTier 节点。
- arm64-v8a 真机验证：SMB 3.1.1 / AES-CMAC 签名，列出 shares、Games、Music；
  `shares` 完成写入→读回→删除；改密码自动重启后旧密码拒绝、新密码成功。
- 最终 arm64-v8a + armeabi-v7a 双 ABI APK 已构建；仍待 ZeroTier 虚拟网 SMB 真机验证（含虚拟 IP:445 代理）与 x86_64 目标打包。

---

## 待办：Android 用户态 SMB 服务端（今晚 Android 构建环境执行）

### 结论（已核实 crates.io，纠正此前误判）
此前判断「Rust 生态无可用 SMB server crate」**不准确**。2026 年已出现可用的纯 Rust 可嵌入服务端：

| crate | 版本 | 事实 | 结论 |
|---|---|---|---|
| `smb-server`（paltaio/rust-smb-server） | 0.12.2 | MIT，2026-12-03 发布，97k 行 Rust，`SmbServer::builder().listen("0.0.0.0:4445")` 可自定义端口，`LocalFsBackend` + 用户认证 + ReadWrite；依赖 tokio + 纯 Rust 加密 + libc(unix)，**不依赖 io_uring / Samba C 库**；17 star / 9401 下载 | ✅ 选定方案 |
| `rocketsmbd` | 1.4.0 | MIT，6k 行，io_uring 端到端、零拷贝，仅 Linux，94 下载 | 强依赖 io_uring，Android/Windows 均不适用 |
| `smb-msg`（afiffon/smb-rs） | 0.13.0 | SMB 消息结构库，带 server feature | 只是「积木」，非完整服务端 |

**因此 Android 免 root 跑 SMB 服务端技术上成立**：用高位端口（如 1445）即用户态免 root，仅绑 445 等 1024 内端口才需要 root。

### 真实约束（务必提前确认）
1. **异步运行时**：`smb-server` 基于 tokio，本项目是同步 `std::net`；需起一个独立 tokio runtime 线程，引入 tokio + 加密依赖，APK 体积与编译耗时增加。
2. **客户端端口兼容**：Windows 资源管理器硬编码 445，连 `\\ip:1445` 不行（Win11 24h2+ 才有 `/TCPPORT`）；macOS Finder / 第三方 App / 安卓文件管理器可指定端口。提示文案要写清。
3. **Android 存储权限**：`LocalFsBackend` 走真实路径，仍需 `MANAGE_EXTERNAL_STORAGE`（复用 `android_storage.rs` 已有授权流程）；`cap-std` / `rustix` 在 Android 的兼容性需真机验证。
4. **成熟度风险**：`smb-server` 很新（2026-04 建仓、0.12.x），无 Kerberos / oplocks / 变更通知 / 命名管道 / DFS，SMB3 加密为可选 feature；Android 目标几乎无人验证。
5. **虚拟网侧**：复用 `smb_proxy`，libzt 虚拟 IP:445 → `127.0.0.1:<smb_port>`。

### 实施步骤（按优先级，POC 先行）

- [x] **P0 最小 POC：验证 `smb-server` 在 Android 目标能编译、能起服务**
  - 联网拉依赖：`cd ext/nas-native && cargo add smb-server`（当前离线缓存无此 crate，需联网）
  - 确认 MSRV：`smb-server 0.12.2` 要求 `rust_version = 1.95`、`edition = 2024`；核对 Android 构建的 rustc 版本是否 ≥ 1.95
  - 交叉编译检查（3 个 ABI 至少先过 arm64-v8a）：
    ```
    cargo check --target aarch64-linux-android
    cargo check --target armv7-linux-androideabi
    cargo check --target x86_64-linux-android
    ```
  - 若 `cap-std`/`rustix`/`tokio` 在 Android 目标编译失败，评估改用 `smb-server` 的 pluggable backend（自定义后端对接 `android_storage`），或降级方案
  - **这一步通过才继续往下做**，否则及时止损

- [x] **P1 配置项与后端**
  - `config.rs` 加 `smb_port: u16`（默认 445，Android 建议 1445）、`smb_password` 或复用现有 `username`/`password` 作为 SMB 凭据
  - 新增 `src/smb_userspace.rs`（`#[cfg(target_os = "android")]`）：用 tokio runtime 包 `smb-server`，把 `share_dirs` 映射为 `Share`，绑定 `0.0.0.0:<smb_port>`
  - 生命周期：与现有 `smb::apply` / `clear` 对齐，纳入 `service.rs` 的 `set_smb` / `apply_config` / `shutdown`
  - Windows 端继续用系统 `LanmanServer`（`smb.rs` 不动），Android 端用用户态后端

- [x] **P2 虚拟网打通**
  - `service.rs::sync_zt_smb` 里 `zt::start_smb_proxy(net_id, cfg.smb_port, ...)`（当前硬编码 445，改为读配置）
  - 注意 `zt.rs::start_smb_proxy` 虚拟 IP 侧监听端口 445 可保留（对端客户端默认连 445），本机转发目标改为 `<smb_port>`

- [x] **P3 界面与提示**
  - `App.tsx` SMB 开关 Android 分支：去掉 `disabled={isAndroid}`，改为真实可开启
  - 加 SMB 端口输入（类似 WebDAV 端口），Android 下给提示：「免 root 用高位端口（如 1445）；1024 内端口需 root；Windows 资源管理器默认连 445，非标端口需客户端指定」
  - `App.test.tsx` 补 Android SMB 开启与端口测试
  - `README.md` 更新 Android SMB 说明（去掉「未提供 SMB 后端」）

- [ ] **P4 真机验证**
  - `nsh package --target android -o .nsh\out-android .`
  - 安装 APK，授权 `MANAGE_EXTERNAL_STORAGE`，开启 SMB，确认 `1445` 监听
  - 用 macOS Finder / 安卓文件管理器 / 第三方 App 通过 `smb://<ip>:1445` 验证读写
  - 若加入 ZeroTier，验证虚拟网 SMB 代理

### Android 构建环境速查（README 摘录）
```
ANDROID_HOME / ANDROID_SDK_ROOT = D:\Android\Sdk
ANDROID_NDK_HOME = D:\Android\Sdk\ndk\27.2.12479018
JAVA_HOME = D:\Android\jdk-17
LIBCLANG_PATH = D:\Android\libclang\bin
TEMP / TMP = D:\Android\tmp
Android Rust 目标：aarch64-linux-android / armv7-linux-androideabi / x86_64-linux-android
打包：nsh package --target android -o .nsh\out-android .
libzt 静态库：ext/nas-native/native/android-{arm64-v8a,armeabi-v7a,x86_64}/libzt.a
```

---

## 后续升级：按账号控权（A+B，2026-12-29 记录）
当前权限模型为「每个分享目录一个只读开关」（`readonly_dirs`），所有访问者共用一对账号，
只读对所有人生效，无法区分身份。如需区分「主人可写 / 访客只读」或「某账号对某目录的任意读写组合」，
按以下方向升级（复杂度显著高于目录级，尤其 Windows SMB）：

- 引入多账号表（username/password + 每个账号的目录 ACL：可访问哪些目录、读/写）。
- 认证层：FTP `USER`/`PASS`、WebDAV `basic_auth_ok` 目前只校验单一凭据并只产出
  `authenticated: bool`，需识别具体账号并把身份带进会话/请求；每个读写命令/方法按
  「当前账号 × 目标目录」授权（FTP 写命令分散，WebDAV COPY/MOVE 涉及源与目标两侧）。
- SMB Windows：需为每个账号建 Windows 用户并分别 `icacls` 授权（只读 RX / 可写 M），
  与现有临时账号机制叠加，是最重的一块；Android `smb-server` 的 `Share::user(username, Access)` 相对容易。
- 界面与远程：新增账号管理页与账号-目录权限矩阵编辑，`NasClient`/`admin.rs` 白名单/`RemoteState` 同步扩展。
- 轻量折中（若只需「我可写、访客只读」）：两档账号（管理员全读写 + 访客全局只读），
  认证只需区分是否管理员，SMB 只需两套 ACL，成本远低于完整矩阵。

## 其他历史待办（供参考）
- M7：Linux 打包验证（需 Linux 构建环境；libzt Linux 原生库未编译，当前用 stub）。
- app id `com.nshnas.app` 正式发布前换成用户自己域名下的 id。
- Inno Setup 6 才能生成 setup.exe（当前只有目录 + zip）。
