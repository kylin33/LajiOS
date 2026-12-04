fn main() {
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let profile = std::env::var("PROFILE").unwrap();
    let out_dir = format!("{manifest_dir}/../target/aarch64-unknown-none-softfloat/{profile}");

    let hello_elf = format!("{out_dir}/lajios-hello");
    let server_elf = format!("{out_dir}/ipc-server");
    let client_elf = format!("{out_dir}/ipc-client");

    println!("cargo:rerun-if-changed={manifest_dir}/linker.ld");
    println!("cargo:rerun-if-changed={hello_elf}");
    println!("cargo:rerun-if-changed={server_elf}");
    println!("cargo:rerun-if-changed={client_elf}");
    println!("cargo:rustc-link-arg-bins=-T{manifest_dir}/linker.ld");
    println!("cargo:rustc-env=USER_HELLO_ELF={hello_elf}");
    println!("cargo:rustc-env=USER_IPC_SERVER_ELF={server_elf}");
    println!("cargo:rustc-env=USER_IPC_CLIENT_ELF={client_elf}");
}