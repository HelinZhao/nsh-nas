//! Windows 系统 SMB 共享管理（M6）。
//!
//! Windows 自带 SMB 服务端（LanmanServer），应用通过 netapi32 的 NetShareAdd /
//! NetShareDel / NetShareEnum 把配置的分享目录发布为文件共享。仅物理网可用，
//! 不接入 libzt 虚拟网（smbd 是系统服务，无法加入应用进程内的用户态网络）。
//!
//! 增删共享需要管理员权限（Administrators / Power Users）；未提权时返回明确错误，
//! 不影响 FTP 与 mDNS。共享名统一加 `NSHNAS_` 前缀，避免误操作系统共享。

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use std::ffi::c_void;

const NERR_SUCCESS: u32 = 0;
const MAX_PREFERRED_LENGTH: u32 = u32::MAX;
const STYPE_DISKTREE: u32 = 0;
const ACCESS_ALL: u32 = 0x7F;
/// 共享级只读权限（ACCESS_READ）：只读分享目录仅允许读取与列目录。
const ACCESS_READ_ONLY: u32 = 0x1;
const SHARE_PREFIX: &str = "NSHNAS_";

#[repr(C)]
struct SHARE_INFO_0 {
    shi0_netname: *const u16,
}

#[repr(C)]
struct SHARE_INFO_2 {
    shi2_netname: *const u16,
    shi2_type: u32,
    shi2_remark: *const u16,
    shi2_permissions: u32,
    shi2_max_uses: u32,
    shi2_current_uses: u32,
    shi2_path: *const u16,
    shi2_passwd: *const u16,
}

#[cfg(target_os = "windows")]
unsafe extern "C" {
    fn NetShareAdd(servername: *const u16, level: u32, buf: *const u8, parm_err: *mut u32) -> u32;
    fn NetShareDel(servername: *const u16, netname: *const u16, reserved: u32) -> u32;
    fn NetShareEnum(
        servername: *const u16,
        level: u32,
        bufptr: *mut *mut u8,
        prefmaxlen: u32,
        entriesread: *mut u32,
        totalentries: *mut u32,
        resume_handle: *mut u32,
    ) -> u32;
    fn NetApiBufferFree(buffer: *const c_void) -> u32;
    fn OpenProcessToken(process: *mut c_void, desired_access: u32, token: *mut *mut c_void) -> i32;
    fn GetTokenInformation(
        token: *mut c_void,
        info_class: u32,
        info: *mut c_void,
        info_len: u32,
        return_len: *mut u32,
    ) -> i32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn OpenSCManagerW(machine: *const u16, database: *const u16, access: u32) -> *mut c_void;
    fn OpenServiceW(scm: *mut c_void, name: *const u16, access: u32) -> *mut c_void;
    fn QueryServiceStatusEx(
        service: *mut c_void,
        info_level: u32,
        buffer: *mut u8,
        size: u32,
        needed: *mut u32,
    ) -> i32;
    fn ShellExecuteW(
        hwnd: *mut c_void,
        operation: *const u16,
        file: *const u16,
        parameters: *const u16,
        directory: *const u16,
        show_cmd: i32,
    ) -> *mut c_void;
}

/// UTF-8 字符串转 NUL 结尾 UTF-16。
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 当前进程是否以管理员权限运行。
#[cfg(target_os = "windows")]
pub fn is_admin() -> bool {
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_ELEVATION: u32 = 20;
    unsafe {
        let mut token = std::ptr::null_mut();
        let proc = usize::MAX as *mut c_void; // GetCurrentProcess() == -1
        if OpenProcessToken(proc, TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut elevation: u32 = 0;
        let mut len: u32 = 0;
        let ok = GetTokenInformation(
            token,
            TOKEN_ELEVATION,
            &mut elevation as *mut _ as *mut c_void,
            std::mem::size_of::<u32>() as u32,
            &mut len,
        );
        CloseHandle(token);
        ok != 0 && elevation != 0
    }
}

/// 通过 UAC 以管理员身份重新启动本应用（Windows 无法原地提权，只能重启新进程）。
/// 调用前应先保存 `smb_enabled = true`，重启后 `apply_config` 会自动恢复 SMB 共享。
/// 返回 Err 表示用户取消 UAC 或启动失败（当前进程保持不变）。
#[cfg(target_os = "windows")]
pub fn relaunch_as_admin() -> Result<(), String> {
    const SW_SHOWNORMAL: i32 = 1;
    const ERROR_CANCELLED: usize = 1223;
    let exe = std::env::current_exe().map_err(|e| format!("无法获取程序路径: {e}"))?;
    let exe_w = to_wide(&exe.to_string_lossy());
    let runas = to_wide("runas");
    unsafe {
        let ret = ShellExecuteW(
            std::ptr::null_mut(),
            runas.as_ptr(),
            exe_w.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        ) as usize;
        if ret > 32 {
            Ok(())
        } else if ret == ERROR_CANCELLED {
            Err("已取消管理员授权".into())
        } else {
            Err(format!("请求管理员权限失败（错误码 {ret}）"))
        }
    }
}

/// LanmanServer（Server）服务是否在运行。
#[cfg(target_os = "windows")]
pub fn service_running() -> bool {
    const SC_MANAGER_CONNECT: u32 = 0x0001;
    const SERVICE_QUERY_STATUS: u32 = 0x0004;
    const SC_STATUS_PROCESS_INFO: u32 = 0;
    #[repr(C)]
    struct SERVICE_STATUS_PROCESS {
        dwServiceType: u32,
        dwCurrentState: u32,
        dwControlsAccepted: u32,
        dwWin32ExitCode: u32,
        dwServiceSpecificExitCode: u32,
        dwCheckPoint: u32,
        dwWaitHint: u32,
        dwProcessId: u32,
        dwServiceTagId: u32,
    }
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return false;
        }
        let svc = OpenServiceW(scm, to_wide("LanmanServer").as_ptr(), SERVICE_QUERY_STATUS);
        if svc.is_null() {
            CloseHandle(scm);
            return false;
        }
        let mut status = SERVICE_STATUS_PROCESS {
            dwServiceType: 0,
            dwCurrentState: 0,
            dwControlsAccepted: 0,
            dwWin32ExitCode: 0,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: 0,
            dwWaitHint: 0,
            dwProcessId: 0,
            dwServiceTagId: 0,
        };
        let mut needed: u32 = 0;
        let ok = QueryServiceStatusEx(
            svc,
            SC_STATUS_PROCESS_INFO,
            &mut status as *mut _ as *mut u8,
            std::mem::size_of::<SERVICE_STATUS_PROCESS>() as u32,
            &mut needed,
        );
        CloseHandle(svc);
        CloseHandle(scm);
        // SERVICE_RUNNING = 4
        ok != 0 && status.dwCurrentState == 4
    }
}

/// 列出本机所有共享名（level 0，交互式用户无需管理员权限）。
#[cfg(target_os = "windows")]
fn enumerate_shares() -> Result<Vec<String>, u32> {
    unsafe {
        let mut buf: *mut u8 = std::ptr::null_mut();
        let mut read: u32 = 0;
        let mut total: u32 = 0;
        let mut resume: u32 = 0;
        let res = NetShareEnum(
            std::ptr::null(),
            0,
            &mut buf,
            MAX_PREFERRED_LENGTH,
            &mut read,
            &mut total,
            &mut resume,
        );
        if res != NERR_SUCCESS && res != 234 {
            // 234 = ERROR_MORE_DATA（带部分结果，仍可读取）
            return Err(res);
        }
        let entries = std::slice::from_raw_parts(buf as *const SHARE_INFO_0, read as usize);
        let mut names = Vec::with_capacity(read as usize);
        for e in entries {
            if !e.shi0_netname.is_null() {
                // LMSTR 是 NUL 结尾的 UTF-16 字符串。
                let wide = std::slice::from_raw_parts(e.shi0_netname, wcslen(e.shi0_netname));
                names.push(String::from_utf16_lossy(wide));
            }
        }
        NetApiBufferFree(buf as *const c_void);
        Ok(names)
    }
}

#[cfg(target_os = "windows")]
unsafe fn wcslen(p: *const u16) -> usize {
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    n
}

/// 本应用创建的共享名列表。
#[cfg(target_os = "windows")]
pub fn our_shares() -> Result<Vec<String>, String> {
    enumerate_shares()
        .map(|all| all.into_iter().filter(|n| n.starts_with(SHARE_PREFIX)).collect())
        .map_err(|code| format!("NetShareEnum 失败: {code}"))
}

/// 生成合法且不重复的共享名（前缀 + 清洗后的目录名 + 短哈希）。
fn share_name(path: &str) -> String {
    let dir = path
        .replace('\\', "/")
        .split('/')
        .filter(|s| !s.is_empty())
        .last()
        .unwrap_or("share")
        .to_owned();
    let clean: String = dir
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .take(20)
        .collect();
    // 简单确定性哈希（FNV-1a 低 32 位），区分同名目录。
    let mut hash: u32 = 2166136261;
    for b in path.bytes() {
        hash ^= b as u32;
        hash = hash.wrapping_mul(16777619);
    }
    format!("{SHARE_PREFIX}{}_{:08x}", if clean.is_empty() { "share" } else { &clean }, hash)
}

/// 删除本应用创建的所有 SMB 共享。
#[cfg(target_os = "windows")]
pub fn clear() -> Result<usize, String> {
    let names = our_shares()?;
    let mut removed = 0;
    for name in names {
        let wide = to_wide(&name);
        let res = unsafe { NetShareDel(std::ptr::null(), wide.as_ptr(), 0) };
        if res == NERR_SUCCESS {
            removed += 1;
        }
    }
    Ok(removed)
}

/// 把分享目录发布为 Windows SMB 共享（先清理旧共享，再逐个建立）。
#[cfg(target_os = "windows")]
pub fn apply(dirs: &[String], readonly_dirs: &[String]) -> Result<Vec<String>, String> {
    if !is_admin() {
        return Err("创建 SMB 共享需要管理员权限，请以管理员身份运行本应用（FTP 不受影响）".into());
    }
    if !service_running() {
        return Err("Windows SMB 服务（Server）未运行，请在系统服务中启用".into());
    }
    clear()?;
    let mut created = Vec::new();
    for dir in dirs {
        let netname = share_name(dir);
        let name_w = to_wide(&netname);
        let remark_w = to_wide("NSH NAS 共享");
        let path_w = to_wide(dir);
        let permissions = if readonly_dirs.iter().any(|ro| ro == dir) {
            ACCESS_READ_ONLY
        } else {
            ACCESS_ALL
        };
        let info = SHARE_INFO_2 {
            shi2_netname: name_w.as_ptr(),
            shi2_type: STYPE_DISKTREE,
            shi2_remark: remark_w.as_ptr(),
            shi2_permissions: permissions,
            shi2_max_uses: u32::MAX, // 无限制
            shi2_current_uses: 0,
            shi2_path: path_w.as_ptr(),
            shi2_passwd: std::ptr::null(),
        };
        let mut parm_err: u32 = 0;
        let res = unsafe {
            NetShareAdd(
                std::ptr::null(),
                2,
                &info as *const _ as *const u8,
                &mut parm_err,
            )
        };
        if res != NERR_SUCCESS {
            return Err(format!("创建 SMB 共享 {netname} 失败（错误码 {res}，参数 {parm_err}）"));
        }
        created.push(netname);
    }
    Ok(created)
}

// 非 Windows 平台的空实现。
#[cfg(not(target_os = "windows"))]
pub fn is_admin() -> bool { false }
#[cfg(not(target_os = "windows"))]
pub fn relaunch_as_admin() -> Result<(), String> { Err("仅 Windows 支持".into()) }
#[cfg(not(target_os = "windows"))]
pub fn service_running() -> bool { false }
#[cfg(not(target_os = "windows"))]
pub fn our_shares() -> Result<Vec<String>, String> { Ok(Vec::new()) }
#[cfg(not(target_os = "windows"))]
pub fn clear() -> Result<usize, String> { Ok(0) }
#[cfg(not(target_os = "windows"))]
pub fn apply(_: &[String], _: &[String]) -> Result<Vec<String>, String> { Err("SMB 仅支持 Windows".into()) }

#[cfg(test)]
mod tests {
    #[test]
    fn smb_probe_readonly() {
        let admin = super::is_admin();
        let running = super::service_running();
        let shares = super::our_shares();
        eprintln!("SMB admin={admin} service_running={running} our_shares={shares:?}");
        assert!(shares.is_ok(), "NetShareEnum 应可列举: {:?}", shares.err());
    }
}
