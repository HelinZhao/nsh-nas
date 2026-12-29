# TODO — NSH NAS 后续待办

## Android 用户态 SMB 剩余验证
- [ ] ZeroTier 虚拟网 SMB 真机验证（虚拟 IP:445 → 本机 `smb_port` 代理）。
- [ ] x86_64 Android 目标打包验证。

## 远程管理 / UI 观测项
- [ ] 服务总览的运行数量应包含 WebDAV；当前 `activeServiceNames` 只统计 FTP/mDNS/SMB/ZeroTier。
- [ ] 是否支持远程修改管理端口：`RemoteNasClient.setAdminPort` 已有方法，但 `/api/call` 还没有 `setAdminPort`，需要先设计避免在管理请求线程中停止自身导致死锁。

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
