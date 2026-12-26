//! Android 的 Wi-Fi 多播接收锁。
//!
//! Android 默认会过滤组播包；mDNS UdpSocket 绑定 5353 前需要持有
//! `WifiManager.MulticastLock`。桌面平台返回空守护对象，不做任何事。

/// 在 mDNS 服务存活期间持有的多播锁；Drop 时释放。
pub struct MulticastLock {
    #[cfg(target_os = "android")]
    lock: jni::objects::GlobalRef,
}

impl MulticastLock {
    pub fn acquire() -> Result<Self, String> {
        #[cfg(target_os = "android")]
        {
            use jni::objects::{JObject, JValue};
            use jni::JavaVM;

            let context = ndk_context::android_context();
            // SAFETY: NSH initializes ndk-context once with the process JavaVM and a global
            // application Context reference before app code runs.
            let vm = unsafe { JavaVM::from_raw(context.vm().cast()) }
                .map_err(|e| format!("JNI JavaVM 无效: {e}"))?;
            let mut env = vm
                .attach_current_thread()
                .map_err(|e| format!("JNI 附加线程失败: {e}"))?;
            let context_obj = unsafe { JObject::from_raw(context.context().cast()) };
            let service = env
                .new_string("wifi")
                .map_err(|e| format!("创建 WifiManager 服务名失败: {e}"))?;
            let manager = env
                .call_method(
                    &context_obj,
                    "getSystemService",
                    "(Ljava/lang/String;)Ljava/lang/Object;",
                    &[JValue::Object(&service)],
                )
                .and_then(|value| value.l())
                .map_err(|e| format!("获取 WifiManager 失败: {e}"))?;
            if manager.is_null() {
                return Err("WifiManager 不可用".to_owned());
            }
            let tag = env
                .new_string("NSH NAS mDNS")
                .map_err(|e| format!("创建多播锁标签失败: {e}"))?;
            let lock = env
                .call_method(
                    &manager,
                    "createMulticastLock",
                    "(Ljava/lang/String;)Landroid/net/wifi/WifiManager$MulticastLock;",
                    &[JValue::Object(&tag)],
                )
                .and_then(|value| value.l())
                .map_err(|e| format!("创建 MulticastLock 失败: {e}"))?;
            if lock.is_null() {
                return Err("MulticastLock 为空".to_owned());
            }
            env.call_method(&lock, "setReferenceCounted", "(Z)V", &[JValue::Bool(0)])
                .map_err(|e| format!("设置 MulticastLock 引用计数模式失败: {e}"))?;
            env.call_method(&lock, "acquire", "()V", &[])
                .map_err(|e| format!("申请 MulticastLock 失败: {e}"))?;
            let lock = env
                .new_global_ref(&lock)
                .map_err(|e| format!("保存 MulticastLock 全局引用失败: {e}"))?;
            Ok(Self { lock })
        }
        #[cfg(not(target_os = "android"))]
        {
            Ok(Self {})
        }
    }
}

#[cfg(target_os = "android")]
impl Drop for MulticastLock {
    fn drop(&mut self) {
        use jni::JavaVM;

        let context = ndk_context::android_context();
        let Ok(vm) = (unsafe { JavaVM::from_raw(context.vm().cast()) }) else {
            return;
        };
        let Ok(mut env) = vm.attach_current_thread() else {
            return;
        };
        if let Err(e) = env.call_method(self.lock.as_obj(), "release", "()V", &[]) {
            log::warn!("释放 Android MulticastLock 失败: {e}");
            let _ = env.exception_clear();
        }
    }
}
