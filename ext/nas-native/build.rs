fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=native/win-x64/zt.lib");

    #[cfg(target_os = "windows")]
    {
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
    }
}
