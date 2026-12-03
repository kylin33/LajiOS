fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let profile = std::env::var("PROFILE").unwrap();
    let hello_elf = format!(
        "{manifest_dir}/../target/aarch64-unknown-none-softfloat/{profile}/lajios-hello"
    );

    println!("cargo:rerun-if-changed={manifest_dir}/linker.ld");
    println!("cargo:rerun-if-changed={hello_elf}");
    println!("cargo:rustc-link-arg-bins=-T{manifest_dir}/linker.ld");
    println!("cargo:rustc-env=USER_HELLO_ELF={hello_elf}");
}