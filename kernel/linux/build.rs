fn main() {
    println!("cargo:rustc-check-cfg=cfg(keruba_network)");
    println!("cargo:rustc-check-cfg=cfg(keruba_net_client)");
    let mut root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let network = env!("CARGO_PKG_NAME") == "keruba-network";
    if network {
        println!("cargo:rustc-cfg=keruba_network");
        if std::env::var_os("CARGO_FEATURE_BOOTSTRAP").is_some()
            || std::env::var_os("CARGO_FEATURE_XAVIER_ETHERNET").is_some()
        {
            println!("cargo:rustc-cfg=keruba_net_client");
        }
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
    println!("cargo:rustc-check-cfg=cfg(keruba_gv11b_gr)");
    println!("cargo:rerun-if-env-changed=KERUBA_GV11B_GR");
    println!("cargo:rustc-check-cfg=cfg(keruba_gv11b_firmware)");
    println!("cargo:rerun-if-env-changed=KERUBA_GV11B_FIRMWARE");
    if guest
        && std::env::var_os("CARGO_FEATURE_XAVIER_GPU").is_some()
        && std::env::var_os("KERUBA_GV11B_FIRMWARE").is_some()
    {
        println!("cargo:rustc-cfg=keruba_gv11b_firmware");
        if std::env::var("KERUBA_GV11B_GR").as_deref() == Ok("1") {
            println!("cargo:rustc-cfg=keruba_gv11b_gr");
        }
    }
    println!("cargo:rustc-check-cfg=cfg(keruba_xavier)");
    // The standalone storage probe shares drivers with this image.
    println!("cargo:rustc-check-cfg=cfg(disk_read)");
    println!(
        "cargo:rustc-check-cfg=cfg(feature, values(\"xavier-storage\", \"xavier-storage-write\", \"xavier-ethernet\", \"xavier-root\", \"xavier-capture\", \"xavier-gpu\", \"xavier-kms\", \"xavier-hdmi-test\"))"
    );
    // The NVMe root owns the controller from mount to shutdown. Only
    // initrd profiles register the read-only raw block endpoints.
    println!("cargo:rustc-check-cfg=cfg(keruba_xavier_raw)");
    if std::env::var_os("CARGO_FEATURE_XAVIER_STORAGE").is_some()
        && std::env::var_os("CARGO_FEATURE_XAVIER_ROOT").is_none()
    {
        println!("cargo:rustc-cfg=keruba_xavier_raw");
    }
    let xavier = std::env::var_os("CARGO_FEATURE_XAVIER").is_some();
    if xavier {
        assert!(
            !network || std::env::var_os("CARGO_FEATURE_XAVIER_ETHERNET").is_some(),
            "Xavier networking requires the xavier-ethernet feature"
        );
        let root = std::env::var_os("CARGO_FEATURE_XAVIER_ROOT").is_some();
        assert!(
            !x86 && (!guest || std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64"))
                && std::env::var_os("CARGO_FEATURE_DISK").is_some() == root
                && std::env::var_os("CARGO_FEATURE_LARGE_ROOT").is_none()
                && std::env::var_os("CARGO_FEATURE_XAVIER_STORAGE_WRITE").is_some() == root,
            "Xavier requires the AArch64 initrd profile or xavier-root"
        );
        println!("cargo:rustc-cfg=keruba_xavier");
        if root && guest {
            println!("cargo:rustc-link-arg-bin=keruba-linux=--defsym=__xavier_root=1");
        }
    }
    if x86 {
        println!("cargo:rustc-cfg=keruba_x86");
    }
    println!("cargo:rustc-check-cfg=cfg(keruba_pvh_ram)");
    let dynamic = std::env::var_os("CARGO_FEATURE_DYNAMIC_RAM").is_some();
    if x86 && (std::env::var_os("CARGO_FEATURE_PVH_RAM").is_some() || (guest && dynamic)) {
        println!("cargo:rustc-cfg=keruba_pvh_ram");
    }
    let disk = std::env::var_os("CARGO_FEATURE_DISK").is_some();
    println!("cargo:rustc-check-cfg=cfg(keruba_high_pci)");
    if x86
        && (std::env::var_os("CARGO_FEATURE_BOOTSTRAP").is_some()
            || (guest && dynamic && (disk || network)))
    {
        println!("cargo:rustc-cfg=keruba_high_pci");
    }
    let large_initrd = std::env::var_os("CARGO_FEATURE_LARGE_INITRD").is_some();
    let dynamic_disk = std::env::var_os("CARGO_FEATURE_DYNAMIC_DISK").is_some();
    println!("cargo:rustc-check-cfg=cfg(keruba_dynamic_ram)");
    println!("cargo:rustc-check-cfg=cfg(keruba_dynamic_disk)");
    println!("cargo:rustc-check-cfg=cfg(keruba_runtime)");
    if dynamic {
        assert!(
            disk == dynamic_disk
                && !large_initrd
                && std::env::var_os("CARGO_FEATURE_BOOTSTRAP").is_none(),
            "select dynamic-ram or dynamic-disk without large-initrd or the fixed bootstrap profile"
        );
        println!("cargo:rustc-cfg=keruba_dynamic_ram");
        if dynamic_disk {
            println!("cargo:rustc-cfg=keruba_dynamic_disk");
        }
        if guest {
            println!("cargo:rustc-cfg=keruba_runtime");
        }
    }
    // The fixed disk and larger initrd builds keep their BSS-backed namespace.
    println!("cargo:rustc-check-cfg=cfg(keruba_separate_tables)");
    if !dynamic && (disk || large_initrd) {
        println!("cargo:rustc-cfg=keruba_separate_tables");
    }
    println!("cargo:rustc-check-cfg=cfg(keruba_shared)");
    // File aliases and writeback use the large-root cache. Anonymous
    // aliases use the same machinery with a smaller pool in other builds.
    let file_cache = !dynamic && std::env::var_os("CARGO_FEATURE_LARGE_ROOT").is_some();
    println!("cargo:rustc-check-cfg=cfg(keruba_fixed_server)");
    if file_cache && std::env::var_os("CARGO_FEATURE_SERVER_ROOT").is_some() {
        println!("cargo:rustc-cfg=keruba_fixed_server");
    }
    if file_cache {
        println!("cargo:rustc-cfg=keruba_shared");
    }
    println!("cargo:rustc-check-cfg=cfg(keruba_file_alias)");
    // Runtime image builds keep their own frame-backed aliases. Hosted
    // profiles use the old test MMU and exercise its fixed cache separately.
    if file_cache || (guest && dynamic_disk) {
        println!("cargo:rustc-cfg=keruba_file_alias");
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
        } else if !file_cache && !dynamic {
            println!("cargo:rustc-link-arg-bin=keruba-linux=--defsym=__anonymous_start=0x43e00000");
        }
        println!(
            "cargo:rustc-link-arg-bin=keruba-linux=-T{}",
            linker.display()
        );
    }
}
