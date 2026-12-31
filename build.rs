fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Match `tsuzuri_diagnostics::parallel::WORKER_STACK_BYTES` (8 MiB, the POSIX default
        // main-thread stack) instead of the 1 MiB Windows PE default so compiler and LSP stages
        // running on the main thread have the same stack budget as worker threads.
        const WINDOWS_MAIN_STACK_BYTES: usize = 8 << 20;
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            println!("cargo::rustc-link-arg-bins=/STACK:{WINDOWS_MAIN_STACK_BYTES}");
            println!("cargo::rustc-link-arg-tests=/STACK:{WINDOWS_MAIN_STACK_BYTES}");
        } else {
            println!("cargo::rustc-link-arg-bins=-Wl,--stack,{WINDOWS_MAIN_STACK_BYTES}");
            println!("cargo::rustc-link-arg-tests=-Wl,--stack,{WINDOWS_MAIN_STACK_BYTES}");
        }
    }
}
