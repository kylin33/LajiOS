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
    let ramdisk_mode = args.iter().any(|a| a == "--ramdisk");
    let cmd = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("help");

    let root = workspace_root();
    let res = match cmd {
        "run" => run_os(&root, release, ramdisk_mode),
        "build" => build_all(&root, release),
        "disk" => build_disk(&root, release),
        "clean" => clean(&root),
        "boot" => boot_only(&root, release, ramdisk_mode),
        "test" => run_tests(&root, release),
        "rpi5" => build_rpi5(&root, release),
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
    println!("  rpi5    Build Raspberry Pi 5 raw image (target/rpi5/kernel_2712.img)");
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

fn user_disk_entries(root: &Path, release: bool) -> Vec<(&'static str, PathBuf)> {
    let out_dir = target_dir(root, release);
    DISK_FILES
        .iter()
        .map(|&(disk_name, bin_name)| (disk_name, out_dir.join(bin_name)))
        .collect()
}

fn pack_disk_to(root: &Path, out_path: &Path, release: bool) -> Result<(), String> {
    println!("[xtask] Building user apps...");
    build_packages(root, USER_PACKAGES, release)?;

    let entries = user_disk_entries(root, release);
    println!("[xtask] Packing {}...", out_path.display());
    mkfs::build_disk_image(out_path, &entries)
}

fn pack_ramdisk(root: &Path, release: bool) -> Result<PathBuf, String> {
    let ramdisk_path = root.join("target").join("ramdisk.img");
    let entries = user_disk_entries(root, release);
    println!("[xtask] Packing compact RamDisk {}...", ramdisk_path.display());
    mkfs::build_disk_image_sized(&ramdisk_path, &entries, 128, 256)?;
    Ok(ramdisk_path)
}

fn build_kernel(root: &Path, ramdisk_path: &Path, release: bool) -> Result<(), String> {
    println!("[xtask] Building kernel (embedded RamDisk)...");
    let mut cmd = Command::new(cargo_bin());
    cmd.current_dir(root)
        .env("LAJIOS_RAMDISK_IMG", ramdisk_path)
        .args(["build", "--target", TARGET, "-p", "lajios-kernel"]);
    if release {
        cmd.arg("--release");
    }
    run_cmd(&mut cmd)
}

fn build_disk(root: &Path, release: bool) -> Result<(), String> {
    pack_disk_to(root, &root.join("disk.img"), release)
}

fn run_tests(root: &Path, release: bool) -> Result<(), String> {
    let test_disk = root.join("target").join("test-disk.img");
    pack_disk_to(root, &test_disk, release)?;
    let ramdisk = pack_ramdisk(root, release)?;
    build_kernel(root, &ramdisk, release)?;

    let kernel_elf = target_dir(root, release).join("lajios-kernel");
    test_runner::run_suite(root, &kernel_elf, &test_disk)
}

fn build_all(root: &Path, release: bool) -> Result<(), String> {
    build_disk(root, release)?;
    let ramdisk = pack_ramdisk(root, release)?;
    build_kernel(root, &ramdisk, release)
}

fn run_os(root: &Path, release: bool, ramdisk_mode: bool) -> Result<(), String> {
    build_all(root, release)?;
    boot_only(root, release, ramdisk_mode)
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

fn boot_only(root: &Path, release: bool, ramdisk_mode: bool) -> Result<(), String> {
    let kernel_elf = target_dir(root, release).join("lajios-kernel");
    let mut qemu = Command::new("qemu-system-aarch64");
    qemu.current_dir(root).args([
        "-machine", "virt,gic-version=3",
        "-cpu", "cortex-a72",
        "-smp", if ramdisk_mode { "1" } else { "4" },
        "-nographic",
    ]);

    if ramdisk_mode {
        println!("[xtask] Booting QEMU in single-core RamDisk mode (no VirtIO disk)...");
    } else {
        let disk_img = root.join("disk.img");
        if !disk_img.exists() {
            return Err("disk.img not found, run `cargo xtask run` first".to_string());
        }
        println!("[xtask] Booting QEMU with existing disk.img...");
        qemu.args([
            "-global", "virtio-mmio.force-legacy=false",
            "-drive", &format!("file={},if=none,format=raw,id=hd0", disk_img.display()),
            "-device", "virtio-blk-device,drive=hd0",
        ]);
    }

    qemu.args([
        "-kernel", kernel_elf.to_str().ok_or("Invalid kernel path")?,
    ]);
    run_cmd(&mut qemu)
}

fn find_objcopy() -> Result<&'static str, String> {
    for tool in ["rust-objcopy", "llvm-objcopy", "aarch64-linux-gnu-objcopy"] {
        if Command::new(tool)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
        {
            return Ok(tool);
        }
    }
    Err("No objcopy found. Install cargo-binutils (`cargo install cargo-binutils && rustup component add llvm-tools`) or `sudo apt install llvm`.".to_string())
}

fn build_rpi5(root: &Path, release: bool) -> Result<(), String> {
    println!("[xtask] Building user apps for Raspberry Pi 5...");
    build_packages(root, USER_PACKAGES, release)?;

    let ramdisk = pack_ramdisk(root, release)?;

    println!("[xtask] Building lajios-kernel (board-rpi5, embedded RamDisk)...");
    let mut cmd = Command::new(cargo_bin());
    cmd.current_dir(root)
        .env("LAJIOS_RAMDISK_IMG", &ramdisk)
        .args([
            "build",
            "--target",
            TARGET,
            "-p",
            "lajios-kernel",
            "--no-default-features",
            "--features",
            "board-rpi5",
        ]);
    if release {
        cmd.arg("--release");
    }
    run_cmd(&mut cmd)?;

    let kernel_elf = target_dir(root, release).join("lajios-kernel");
    let out_dir = root.join("target").join("rpi5");
    fs::create_dir_all(&out_dir).map_err(|e| e.to_string())?;
    let out_img = out_dir.join("kernel_2712.img");

    let objcopy = find_objcopy()?;
    println!("[xtask] Converting ELF -> {} using {}...", out_img.display(), objcopy);
    let mut oc = Command::new(objcopy);
    oc.args(["-O", "binary"])
        .arg(&kernel_elf)
        .arg(&out_img);
    run_cmd(&mut oc)?;

    let size_kib = fs::metadata(&out_img).map(|m| m.len() / 1024).unwrap_or(0);
    println!(
        "[xtask] Ready: {} ({} KiB). Copy it to your Raspberry Pi 5 FAT32 boot partition.",
        out_img.display(),
        size_kib
    );
    Ok(())
}