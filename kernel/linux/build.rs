fn main() {
    println!("cargo:rustc-check-cfg=cfg(keruba_network)");
    let mut root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    if env!("CARGO_PKG_NAME") == "keruba-network" {
        println!("cargo:rustc-cfg=keruba_network");
        root = root.join("../linux");
    }
    println!("cargo:rustc-check-cfg=cfg(keruba_x86)");
    println!("cargo:rerun-if-env-changed=KERUBA_X86_TEST");
    let guest = std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("none");
    let x86 = if guest {
        std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64")
    } else {
        std::env::var("KERUBA_X86_TEST").as_deref() == Ok("1")
    };
    println!("cargo:rustc-check-cfg=cfg(keruba_xavier)");
    let xavier = std::env::var_os("CARGO_FEATURE_XAVIER").is_some();
    if xavier {
        assert!(
            !x86 && (!guest || std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64"))
                && std::env::var_os("CARGO_FEATURE_DISK").is_none(),
            "Xavier requires the AArch64 initrd profile"
        );
        println!("cargo:rustc-cfg=keruba_xavier");
    }
    if x86 {
        println!("cargo:rustc-cfg=keruba_x86");
    }
    println!("cargo:rustc-check-cfg=cfg(keruba_pvh_ram)");
    if x86 && std::env::var_os("CARGO_FEATURE_PVH_RAM").is_some() {
        println!("cargo:rustc-cfg=keruba_pvh_ram");
    }
    // Larger RAM roots and disk roots share the BSS-backed namespace.
    // Only a disk build may probe devices or allocate writeback buffers.
    println!("cargo:rustc-check-cfg=cfg(keruba_dynamic_ram)");
    println!("cargo:rustc-check-cfg=cfg(keruba_runtime)");
    if std::env::var_os("CARGO_FEATURE_DYNAMIC_RAM").is_some() {
        assert!(
            std::env::var_os("CARGO_FEATURE_DISK").is_none()
                && std::env::var_os("CARGO_FEATURE_LARGE_INITRD").is_none()
                && (!guest || xavier),
            "dynamic-ram uses the Xavier RAM-root image or its hosted tests"
        );
        println!("cargo:rustc-cfg=keruba_dynamic_ram");
        if guest {
            println!("cargo:rustc-cfg=keruba_runtime");
        }
    }
    println!("cargo:rustc-check-cfg=cfg(keruba_separate_tables)");
    if std::env::var_os("CARGO_FEATURE_DISK").is_some()
        || std::env::var_os("CARGO_FEATURE_LARGE_INITRD").is_some()
    {
        println!("cargo:rustc-cfg=keruba_separate_tables");
    }
    println!("cargo:rustc-check-cfg=cfg(keruba_shared)");
    // File aliases and writeback use the large-root cache. Anonymous
    // aliases use the same machinery with a smaller pool in other builds.
    let file_cache = std::env::var_os("CARGO_FEATURE_LARGE_ROOT").is_some();
    if file_cache {
        println!("cargo:rustc-cfg=keruba_shared");
    }
    let linker = root.join(if x86 { "linker-x86_64.ld" } else { "linker.ld" });
    println!("cargo:rerun-if-changed={}", linker.display());
    if guest {
        if std::env::var_os("CARGO_FEATURE_BOOTSTRAP").is_some() {
            assert!(x86 || std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64"));
            println!("cargo:rustc-link-arg-bin=keruba-linux=--defsym=__bootstrap_profile=1");
        }
        if xavier {
            println!("cargo:rustc-link-arg-bin=keruba-linux=--defsym=__xavier_profile=1");
            println!("cargo:rustc-link-arg-bin=keruba-linux=--defsym=__anonymous_start=0x83e00000");
        } else if !file_cache {
            println!("cargo:rustc-link-arg-bin=keruba-linux=--defsym=__anonymous_start=0x43e00000");
        }
        println!(
            "cargo:rustc-link-arg-bin=keruba-linux=-T{}",
            linker.display()
        );
    }
}
