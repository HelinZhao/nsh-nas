fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rustc-check-cfg=cfg(libzt)");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
        println!("cargo:rustc-cfg=libzt");
        println!("cargo:rerun-if-changed=native/win-x64/zt.lib");
        println!("cargo:rustc-link-search=native=native/win-x64");
        println!("cargo:rustc-link-lib=static=zt");
        // libzt / ZeroTierOne 依赖的 Windows 系统库
        for lib in [
            "ws2_32",
            "iphlpapi",
            "shlwapi",
            "userenv",
            "advapi32",
            "shell32",
            "ole32",
            "netapi32",
        ] {
            println!("cargo:rustc-link-lib=dylib={lib}");
        }
    } else if target_os == "android" {
        let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
        let abi = match target_arch.as_str() {
            "aarch64" => Some("arm64-v8a"),
            "arm" => Some("armeabi-v7a"),
            "x86_64" => Some("x86_64"),
            _ => None,
        };
        if let Some(abi) = abi {
            let native_dir = format!("native/android-{abi}");
            println!("cargo:rustc-cfg=libzt");
            println!("cargo:rerun-if-changed={native_dir}/libzt.a");
            println!("cargo:rustc-link-search=native={native_dir}");
            println!("cargo:rustc-link-lib=static=zt");
            // libzt 是 C++ 静态库，并调用 Android 日志 API。
            println!("cargo:rustc-link-lib=dylib=log");
            println!("cargo:rustc-link-lib=dylib=android");
            println!("cargo:rustc-link-lib=dylib=c++_static");
            println!("cargo:rustc-link-lib=dylib=c++abi");
        } else {
            println!("cargo:warning=no Android libzt for target architecture {target_arch}; virtual-network services are disabled");
        }
    } else {
        // Linux native libzt is not built yet; those targets use explicit stubs in zt.rs.
        println!("cargo:warning=libzt native library is not configured for {target_os}; virtual-network services are disabled");
    }
}
