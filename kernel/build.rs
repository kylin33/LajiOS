use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    let manifest_dir = env::var("CARGO_MANIFEST_DIR").unwrap();
    let linker_script = if env::var_os("CARGO_FEATURE_BOARD_RPI5").is_some() {
        "linker-rpi5.ld"
    } else {
        "linker.ld"
    };
    println!("cargo:rerun-if-changed={manifest_dir}/{linker_script}");
    println!("cargo:rustc-link-arg-bins=-T{manifest_dir}/{linker_script}");
    println!("cargo:rerun-if-env-changed=LAJIOS_RAMDISK_IMG");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let embed_rs = out_dir.join("ramdisk_embed.rs");

    let asm_src = match env::var("LAJIOS_RAMDISK_IMG") {
        Ok(raw_path) if !raw_path.is_empty() => {
            let path = fs::canonicalize(&raw_path).unwrap_or_else(|_| PathBuf::from(&raw_path));
            if path.exists() {
                let path_str = path.to_string_lossy().replace('\\', "/");
                println!("cargo:rerun-if-changed={path_str}");
                format!(
                    r##"core::arch::global_asm!(
    r#"
    .section .data.ramdisk, "aw"
    .balign 4096
    .global __ramdisk_start
    .global __ramdisk_end
__ramdisk_start:
    .incbin "{path_str}"
    .balign 512
__ramdisk_end:
    "#
);"##
                )
            } else {
                empty_ramdisk_asm()
            }
        }
        _ => empty_ramdisk_asm(),
    };

    fs::write(embed_rs, asm_src).expect("Failed to write ramdisk_embed.rs");
}

fn empty_ramdisk_asm() -> String {
    r##"core::arch::global_asm!(
    r#"
    .section .data.ramdisk, "aw"
    .balign 4096
    .global __ramdisk_start
    .global __ramdisk_end
__ramdisk_start:
__ramdisk_end:
    "#
);"##
    .to_string()
}