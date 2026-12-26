# Native libzt libraries

`win-x64/zt.lib` is the existing Windows x64 static library used by the Windows build.

## Android

The Android static libraries are built from upstream `zerotier/libzt`
commit `a707ea6ae0910efdc1125d04758c411e2e9ea4f9` with the NDK r27c CMake
toolchain, `ANDROID_PLATFORM=android-26`, `Release`, and the pure C API
configuration:

```text
-DBUILD_STATIC_LIB=ON -DBUILD_SHARED_LIB=OFF
-DZTS_NDK_ONLY=ON -DZTS_DISABLE_CENTRAL_API=ON
-DBUILD_HOST_SELFTEST=OFF -DALLOW_INSTALL_TARGET=OFF
```

Upstream's Android branch forces a JNI shared library. Apply
[`libzt-android-static.patch`](./libzt-android-static.patch) to its
`CMakeLists.txt` first so `ZTS_NDK_ONLY=ON` builds the C API static `zt-static`
target instead.

| Rust target | Android ABI | Static library |
| --- | --- | --- |
| `aarch64-linux-android` | `arm64-v8a` | `android-arm64-v8a/libzt.a` |
| `armv7-linux-androideabi` | `armeabi-v7a` | `android-armeabi-v7a/libzt.a` |
| `x86_64-linux-android` | `x86_64` | `android-x86_64/libzt.a` |

`build.rs` selects the matching archive from `CARGO_CFG_TARGET_ARCH`, links it
as `static=zt`, adds Android `log`/`android` and the static C++ runtime, and
enables the real `zt.rs` implementation with `--cfg libzt`.
