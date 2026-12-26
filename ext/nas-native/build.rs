fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "windows" {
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
    } else {
        // Windows libzt is a host-target static library, never link it into Linux/Android.
        // Non-Windows builds currently use the explicit unsupported stubs in zt.rs.
        println!("cargo:warning=libzt native library is not configured for {target_os}; virtual-network services are disabled");
    }
}
