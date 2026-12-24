mod mkfs;
mod test_runner;

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, Command};

const TARGET: &str = "aarch64-unknown-none-softfloat";

const USER_PACKAGES: &[&str] = &[
    "lajios-init",
    "lajios-shell",
    "lajios-hello",
    "lajios-ipc-demo",
    "lajios-utils",
];

const DISK_FILES: &[(&str, &str)] = &[
    ("init", "lajios-init"),
    ("shell", "lajios-shell"),
    ("hello", "lajios-hello"),
    ("ipc-server", "ipc-server"),
    ("ipc-client", "ipc-client"),
    ("echo", "echo"),
    ("upper", "upper"),
    ("ls", "ls"),
    ("cat", "cat"),
    ("tee", "tee"),
    ("cp", "cp"),
    ("rm", "rm"),
    ("mkdir", "mkdir"),
    ("sync", "sync"),
    ("smp_test", "smp_test"),
    ("vm_test", "vm_test"),

];

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let release = args.iter().any(|a| a == "--release");
    let cmd = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("help");

    let root = workspace_root();
    let res = match cmd {
        "run" => run_os(&root, release),
        "build" => build_all(&root, release),
        "disk" => build_disk(&root, release),
        "clean" => clean(&root),
        "boot" => boot_only(&root, release),
        "test" => run_tests(&root, release),
        _ => {
            print_help();
            Ok(())
        }
    };

    if let Err(e) = res {
        eprintln!("[xtask] Error: {}", e);
        process::exit(1);
    }
}

fn print_help() {
    println!("Usage: cargo xtask <command> [--release]");
    println!("Commands:");
    println!("  run     Build user apps, pack disk.img, build kernel, and launch QEMU");
    println!("  build   Build user apps, disk.img, and kernel without launching QEMU");
    println!("  disk    Build user apps and pack disk.img only");
    println!("  clean   Clean build artifacts and disk.img");
    println!("  boot    Build kernel and launch QEMU");
    println!("  test    Run tests");
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask must live inside workspace root")
        .to_path_buf()
}

fn cargo_bin() -> String {
    env::var("CARGO").unwrap_or_else(|_| "cargo".to_string())
}

fn target_dir(root: &Path, release: bool) -> PathBuf {
    let profile = if release { "release" } else { "debug" };
    root.join("target").join(TARGET).join(profile)
}

fn run_cmd(cmd: &mut Command) -> Result<(), String> {
    let status = cmd
        .status()
        .map_err(|e| format!("Failed to spawn {:?}: {}", cmd.get_program(), e))?;
    if !status.success() {
        return Err(format!("Command exited with status {}", status));
    }
    Ok(())
}

fn build_packages(root: &Path, packages: &[&str], release: bool) -> Result<(), String> {
    let mut cmd = Command::new(cargo_bin());
    cmd.current_dir(root)
        .args(["build", "--target", TARGET]);
    for pkg in packages {
        cmd.args(["-p", pkg]);
    }
    if release {
        cmd.arg("--release");
    }
    run_cmd(&mut cmd)
}

fn pack_disk_to(root: &Path, out_path: &Path, release: bool) -> Result<(), String> {
    println!("[xtask] Building user apps...");
    build_packages(root, USER_PACKAGES, release)?;

    let out_dir = target_dir(root, release);
    let entries: Vec<(&str, PathBuf)> = DISK_FILES
        .iter()
        .map(|&(disk_name, bin_name)| (disk_name, out_dir.join(bin_name)))
        .collect();

    println!("[xtask] Packing {}...", out_path.display());
    mkfs::build_disk_image(out_path, &entries)
}

fn build_disk(root: &Path, release: bool) -> Result<(), String> {
    pack_disk_to(root, &root.join("disk.img"), release)
}

fn run_tests(root: &Path, release: bool) -> Result<(), String> {
    let test_disk = root.join("target").join("test-disk.img");
    pack_disk_to(root, &test_disk, release)?;

    println!("[xtask] Building kernel...");
    build_packages(root, &["lajios-kernel"], release)?;

    let kernel_elf = target_dir(root, release).join("lajios-kernel");
    test_runner::run_suite(root, &kernel_elf, &test_disk)
}

fn build_all(root: &Path, release: bool) -> Result<(), String> {
    build_disk(root, release)?;
    println!("[xtask] Building kernel...");
    build_packages(root, &["lajios-kernel"], release)
}

fn run_os(root: &Path, release: bool) -> Result<(), String> {
    build_all(root, release)?;
    boot_only(root, release)
}

fn clean(root: &Path) -> Result<(), String> {
    let disk = root.join("disk.img");
    if disk.exists() {
        fs::remove_file(&disk).map_err(|e| e.to_string())?;
    }
    let mut cmd = Command::new(cargo_bin());
    cmd.current_dir(root).arg("clean");
    run_cmd(&mut cmd)
}

fn boot_only(root: &Path, release: bool) -> Result<(), String> {
    let kernel_elf = target_dir(root, release).join("lajios-kernel");
    let disk_img = root.join("disk.img");
    if !disk_img.exists() {
        return Err("disk.img not found, run `cargo xtask run` first".to_string());
    }
    println!("[xtask] Booting QEMU with existing disk.img...");
    let mut qemu = Command::new("qemu-system-aarch64");
    qemu.current_dir(root).args([
        "-machine", "virt,gic-version=3",
        "-cpu", "cortex-a72",
        "-smp", "4",
        "-nographic",
        "-global", "virtio-mmio.force-legacy=false",
        "-drive", &format!("file={},if=none,format=raw,id=hd0", disk_img.display()),
        "-device", "virtio-blk-device,drive=hd0",
        "-kernel", kernel_elf.to_str().ok_or("Invalid kernel path")?,
    ]);
    run_cmd(&mut qemu)
}