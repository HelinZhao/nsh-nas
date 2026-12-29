//! Windows SMB 临时专用账号的生命周期。
//!
//! 账号与随机密码只在 `activate` 时创建，密码仅保存在本进程内存中，不落盘；
//! 用户名和已授权目录写入 `smb_account.json`，供正常关闭、下次启动或异常退出后的
//! 清理使用。清理顺序是先递归撤销目录上的显式 ACE，再删除本地账号。

use crate::config::config_path;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

const ACCOUNT_PREFIX: &str = "NSHNAS_SMB_";

/// 当前进程持有、用于界面展示的临时 SMB 凭据（不写入配置或日志）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SmbCredentials {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct AccountRecord {
    username: String,
    #[serde(default)]
    granted_dirs: Vec<String>,
}

fn active_slot() -> &'static Mutex<Option<SmbCredentials>> {
    static ACTIVE: OnceLock<Mutex<Option<SmbCredentials>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(None))
}

pub fn active() -> Option<SmbCredentials> {
    active_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

fn clear_active() {
    *active_slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

fn state_path() -> PathBuf {
    config_path()
        .parent()
        .map(std::path::Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("smb_account.json")
}

fn load_record() -> Result<Option<AccountRecord>, String> {
    let path = state_path();
    match fs::read_to_string(&path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|e| format!("解析 SMB 临时账号状态 {} 失败: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("读取 SMB 临时账号状态失败: {e}")),
    }
}

fn save_record(record: &AccountRecord) -> Result<(), String> {
    let path = state_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建 SMB 临时账号状态目录失败: {e}"))?;
    }
    let text = serde_json::to_string_pretty(record)
        .map_err(|e| format!("序列化 SMB 临时账号状态失败: {e}"))?;
    fs::write(&path, text).map_err(|e| format!("写入 SMB 临时账号状态失败: {e}"))
}

fn remove_record() -> Result<(), String> {
    match fs::remove_file(state_path()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("删除 SMB 临时账号状态失败: {e}")),
    }
}

fn computer_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_else(|_| ".".to_owned())
}

fn qualified_account(username: &str) -> String {
    format!("{}\\{}", computer_name(), username)
}

#[cfg(target_os = "windows")]
mod imp {
    use super::*;
    use ring::rand::{SecureRandom, SystemRandom};
    use std::ffi::c_void;
    use std::path::Path;
    use std::process::Command;
    use std::ptr::{null_mut, null};

    const NERR_SUCCESS: u32 = 0;
    const NERR_USER_NOT_FOUND: u32 = 2221;
    const USER_PRIV_USER: u32 = 1;
    const UF_SCRIPT: u32 = 0x0001;
    const UF_PASSWD_CANT_CHANGE: u32 = 0x0040;
    const UF_DONT_EXPIRE_PASSWD: u32 = 0x10000;
    const CREATE_NO_WINDOW: u32 = 0x08000000;

    #[repr(C)]
    struct USER_INFO_1 {
        name: *mut u16,
        password: *mut u16,
        password_age: u32,
        privilege: u32,
        home_dir: *mut u16,
        comment: *mut u16,
        flags: u32,
        script_path: *mut u16,
    }

    #[link(name = "netapi32")]
    unsafe extern "C" {
        fn NetUserAdd(
            servername: *const u16,
            level: u32,
            buf: *const u8,
            parm_err: *mut u32,
        ) -> u32;
        fn NetUserDel(servername: *const u16, username: *const u16) -> u32;
        fn NetUserGetInfo(
            servername: *const u16,
            username: *const u16,
            level: u32,
            bufptr: *mut *mut u8,
        ) -> u32;
        fn NetApiBufferFree(buffer: *const c_void) -> u32;
    }

    #[link(name = "advapi32")]
    unsafe extern "C" {
        fn ConvertStringSidToSidW(string_sid: *const u16, sid: *mut *mut c_void) -> i32;
        fn LookupAccountSidW(
            system_name: *const u16,
            sid: *mut c_void,
            name: *mut u16,
            name_len: *mut u32,
            domain: *mut u16,
            domain_len: *mut u32,
            sid_type: *mut u32,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    unsafe extern "C" {
        fn LocalFree(memory: *mut c_void) -> *mut c_void;
    }

    fn to_wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn quiet_command(program: &str) -> Command {
        use std::os::windows::process::CommandExt;
        let mut command = Command::new(program);
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }

    fn run_tool(program: &str, args: &[String]) -> Result<(), String> {
        let output = quiet_command(program)
            .args(args)
            .output()
            .map_err(|e| format!("无法运行 {program}: {e}"))?;
        if output.status.success() {
            return Ok(());
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!(
            "{program} 退出码 {:?}: {} {}",
            output.status.code(),
            stdout.trim(),
            stderr.trim()
        ))
    }

    pub(super) fn account_exists(username: &str) -> Result<bool, String> {
        let name = to_wide(username);
        let mut buffer: *mut u8 = null_mut();
        let code = unsafe { NetUserGetInfo(null(), name.as_ptr(), 1, &mut buffer) };
        if !buffer.is_null() {
            unsafe {
                NetApiBufferFree(buffer as *const c_void);
            }
        }
        if code == NERR_SUCCESS {
            Ok(true)
        } else if code == NERR_USER_NOT_FOUND {
            Ok(false)
        } else {
            Err(format!("查询本地账号 {username} 失败（错误码 {code}）"))
        }
    }

    fn random_bytes(rng: &SystemRandom, buf: &mut [u8]) -> Result<(), String> {
        rng.fill(buf)
            .map_err(|_| "系统安全随机数生成失败".to_owned())
    }

    pub(super) fn generate_username() -> Result<String, String> {
        let rng = SystemRandom::new();
        for _ in 0..8 {
            let mut bytes = [0u8; 4];
            random_bytes(&rng, &mut bytes)?;
            let name = format!("{ACCOUNT_PREFIX}{:08X}", u32::from_le_bytes(bytes));
            if !account_exists(&name)? {
                return Ok(name);
            }
        }
        Err("无法生成未被占用的 SMB 临时账号名".to_owned())
    }

    pub(super) fn generate_password() -> Result<String, String> {
        const UPPER: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
        const LOWER: &[u8] = b"abcdefghijkmnopqrstuvwxyz";
        const DIGIT: &[u8] = b"23456789";
        const ALL: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
        let rng = SystemRandom::new();
        let mut bytes = [0u8; 20];
        random_bytes(&rng, &mut bytes)?;
        let mut chars: Vec<u8> = Vec::with_capacity(20);
        for (i, byte) in bytes.iter().enumerate() {
            let set = match i {
                0 => UPPER,
                1 => LOWER,
                2 => DIGIT,
                _ => ALL,
            };
            chars.push(set[(*byte as usize) % set.len()]);
        }
        // Fisher–Yates 洗牌，避免固定类别位置带来的可预测性。
        for i in (1..chars.len()).rev() {
            let mut b = [0u8; 1];
            random_bytes(&rng, &mut b)?;
            let j = (b[0] as usize) % (i + 1);
            chars.swap(i, j);
        }
        String::from_utf8(chars).map_err(|e| e.to_string())
    }

    fn create_account(username: &str, password: &str) -> Result<(), String> {
        let users_group = builtin_users_group_name()?;
        let mut name = to_wide(username);
        let mut pass = to_wide(password);
        let mut comment = to_wide("NSH NAS temporary SMB account; removed automatically");
        let info = USER_INFO_1 {
            name: name.as_mut_ptr(),
            password: pass.as_mut_ptr(),
            password_age: 0,
            privilege: USER_PRIV_USER,
            home_dir: null_mut(),
            comment: comment.as_mut_ptr(),
            flags: UF_SCRIPT | UF_PASSWD_CANT_CHANGE | UF_DONT_EXPIRE_PASSWD,
            script_path: null_mut(),
        };
        let mut parm_err: u32 = 0;
        let code = unsafe {
            NetUserAdd(
                null(),
                1,
                &info as *const _ as *const u8,
                &mut parm_err,
            )
        };
        if code != NERR_SUCCESS {
            return Err(format!(
                "创建本地临时账号失败（错误码 {code}，参数 {parm_err}）"
            ));
        }
        // NetUserAdd 只创建账号；加入 Users 组后远程 SMB 登录才拥有常规网络登录权限。
        let add_to_users = quiet_command("net.exe")
            .args(["localgroup"])
            .arg(&users_group)
            .arg(username)
            .arg("/add")
            .output()
            .map_err(|e| format!("无法将临时账号加入 Users 组: {e}"))?;
        if !add_to_users.status.success() {
            let _ = delete_account(username);
            return Err(format!(
                "将临时账号加入 Users 组失败: {}",
                String::from_utf8_lossy(&add_to_users.stdout).trim()
            ));
        }
        Ok(())
    }

    /// 通过知名 SID 解析本地化的内置 Users 组名，避免在非英文 Windows 上失败。
    pub(super) fn builtin_users_group_name() -> Result<String, String> {
        let sid_text = to_wide("S-1-5-32-545");
        let mut sid: *mut c_void = null_mut();
        if unsafe { ConvertStringSidToSidW(sid_text.as_ptr(), &mut sid) } == 0 {
            return Err(format!(
                "解析内置 Users 组 SID 失败: {}",
                std::io::Error::last_os_error()
            ));
        }
        let mut name_len: u32 = 0;
        let mut domain_len: u32 = 0;
        let mut sid_type: u32 = 0;
        unsafe {
            LookupAccountSidW(
                null(),
                sid,
                null_mut(),
                &mut name_len,
                null_mut(),
                &mut domain_len,
                &mut sid_type,
            );
        }
        if name_len == 0 {
            unsafe {
                LocalFree(sid);
            }
            return Err("无法查询内置 Users 组的本地化名称".to_owned());
        }
        let mut name = vec![0u16; name_len as usize];
        let mut domain = vec![0u16; domain_len as usize];
        let ok = unsafe {
            LookupAccountSidW(
                null(),
                sid,
                name.as_mut_ptr(),
                &mut name_len,
                domain.as_mut_ptr(),
                &mut domain_len,
                &mut sid_type,
            )
        };
        unsafe {
            LocalFree(sid);
        }
        if ok == 0 {
            return Err(format!(
                "查询内置 Users 组的本地化名称失败: {}",
                std::io::Error::last_os_error()
            ));
        }
        let used = name_len.saturating_sub(1) as usize;
        Ok(String::from_utf16_lossy(&name[..used]))
    }

    fn delete_account(username: &str) -> Result<(), String> {
        let name = to_wide(username);
        let code = unsafe { NetUserDel(null(), name.as_ptr()) };
        if code == NERR_SUCCESS || code == NERR_USER_NOT_FOUND {
            Ok(())
        } else {
            Err(format!("删除本地临时账号失败（错误码 {code}）"))
        }
    }

    fn grant_directory(directory: &str, account: &str, readonly: bool) -> Result<(), String> {
        let rights = if readonly { "RX" } else { "M" };
        run_tool(
            "icacls.exe",
            &[
                directory.to_owned(),
                "/grant:r".to_owned(),
                format!("{account}:(OI)(CI){rights}"),
                "/T".to_owned(),
                "/C".to_owned(),
                "/Q".to_owned(),
            ],
        )
    }

    fn revoke_directory(directory: &str, account: &str) -> Result<(), String> {
        if !Path::new(directory).is_dir() {
            return Ok(());
        }
        run_tool(
            "icacls.exe",
            &[
                directory.to_owned(),
                "/remove:g".to_owned(),
                account.to_owned(),
                "/T".to_owned(),
                "/C".to_owned(),
                "/Q".to_owned(),
            ],
        )
    }

    fn cleanup_record(record: &AccountRecord) -> Result<(), String> {
        if record.username.is_empty() {
            return Ok(());
        }
        if !account_exists(&record.username)? {
            // 账号已不存在时其旧 SID 无法再登录，残留 ACE 不再授予任何主体权限。
            return Ok(());
        }
        let account = qualified_account(&record.username);
        let mut failures = Vec::new();
        for directory in &record.granted_dirs {
            if let Err(e) = revoke_directory(directory, &account) {
                failures.push(format!("{directory}: {e}"));
            }
        }
        if !failures.is_empty() {
            return Err(format!(
                "撤销临时账号的目录权限失败，已保留账号与状态以便重试: {}",
                failures.join("; ")
            ));
        }
        delete_account(&record.username)?;
        if account_exists(&record.username)? {
            return Err("删除本地临时账号后仍可查询到该账号".to_owned());
        }
        Ok(())
    }

    /// 创建本次会话的专用 SMB 账号并递归授予分享目录权限：
    /// 普通目录 Modify，只读目录 Read & Execute。
    /// 任何一步失败都会尽最大努力回滚，不留下半成品账号或授权。
    pub fn activate(dirs: &[String], readonly_dirs: &[String]) -> Result<SmbCredentials, String> {
        if !crate::smb::is_admin() {
            return Err("创建 SMB 临时账号需要管理员权限".to_owned());
        }
        cleanup()?;
        let username = generate_username()?;
        let password = generate_password()?;
        create_account(&username, &password)?;
        let mut record = AccountRecord {
            username: username.clone(),
            granted_dirs: Vec::new(),
        };
        if let Err(e) = save_record(&record) {
            let _ = delete_account(&username);
            return Err(e);
        }
        let account = qualified_account(&username);
        for directory in dirs {
            if !Path::new(directory).is_dir() {
                let err = format!("分享目录不存在，无法授予 SMB 临时账号权限: {directory}");
                let _ = cleanup_record(&record);
                return Err(err);
            }
            let readonly = readonly_dirs.iter().any(|ro| ro == directory);
            if let Err(e) = grant_directory(directory, &account, readonly) {
                let _ = cleanup_record(&record);
                return Err(format!("授予 SMB 临时账号目录权限失败: {e}"));
            }
            record.granted_dirs.push(directory.clone());
            if let Err(e) = save_record(&record) {
                let _ = cleanup_record(&record);
                return Err(e);
            }
        }
        let credentials = SmbCredentials {
            username,
            password,
        };
        *active_slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(credentials.clone());
        Ok(credentials)
    }

    /// 清理临时账号、撤销已记录的目录权限并删除状态文件。
    /// 返回 `Ok(true)` 表示确实清理了一个账号（或一份残留状态）。
    pub fn cleanup() -> Result<bool, String> {
        let Some(record) = load_record()? else {
            clear_active();
            return Ok(false);
        };
        cleanup_record(&record)?;
        remove_record()?;
        clear_active();
        Ok(true)
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::*;

    pub fn activate(_: &[String], _: &[String]) -> Result<SmbCredentials, String> {
        Err("SMB 临时账号仅支持 Windows".to_owned())
    }

    pub fn cleanup() -> Result<bool, String> {
        clear_active();
        Ok(false)
    }
}

pub use imp::{activate, cleanup};

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "windows")]
    #[test]
    fn generated_password_has_twenty_mixed_characters() {
        let password = imp::generate_password().expect("生成随机密码");
        assert_eq!(password.len(), 20);
        assert!(password.chars().any(|c| c.is_ascii_uppercase()));
        assert!(password.chars().any(|c| c.is_ascii_lowercase()));
        assert!(password.chars().any(|c| c.is_ascii_digit()));
        assert!(password.chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn generated_temporary_account_name_fits_windows_limit_and_is_unused() {
        let username = imp::generate_username().expect("生成随机用户名");
        assert!(username.starts_with(ACCOUNT_PREFIX));
        assert!(username.len() <= 20, "Windows 本地用户名最多 20 个字符");
        assert!(!imp::account_exists(&username).expect("查询随机用户名"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn builtin_users_group_resolves_on_localized_windows() {
        let group = imp::builtin_users_group_name().expect("通过 SID 查询内置 Users 组");
        assert!(!group.is_empty());
        eprintln!("Builtin Users group name: {group}");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn activation_requires_admin_and_cleaning_empty_state_is_a_noop() {
        if crate::smb::is_admin() {
            return;
        }
        let dir = std::env::temp_dir().join("nsh-nas-smb-account-nonadmin-test");
        let _ = std::fs::create_dir_all(&dir);
        let err = activate(&[dir.to_string_lossy().into_owned()], &[]).expect_err("普通权限不能创建账号");
        assert!(err.contains("管理员权限"), "错误应提示管理员权限: {err}");
        assert!(active().is_none());
        assert!(!cleanup().expect("没有状态文件时清理应为空操作"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
