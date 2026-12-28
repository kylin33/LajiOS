use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

const PROMPT: &str = "lajios(el0)> ";

struct QemuSession {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<Vec<u8>>,
    log: String,
    cursor: usize,
}

impl QemuSession {
    fn spawn(
        root: &Path,
        kernel_elf: &Path,
        disk_img: Option<&Path>,
        smp: usize,
    ) -> Result<Self, String> {
        let mut cmd = Command::new("qemu-system-aarch64");
        cmd.current_dir(root).args([
            "-machine",
            "virt,gic-version=3",
            "-cpu",
            "cortex-a72",
            "-smp",
            &smp.to_string(),
            "-display",
            "none",
            "-monitor",
            "none",
            "-serial",
            "stdio",
        ]);

        if let Some(img) = disk_img {
            cmd.args([
                "-global",
                "virtio-mmio.force-legacy=false",
                "-drive",
                &format!("file={},if=none,format=raw,id=hd0", img.display()),
                "-device",
                "virtio-blk-device,drive=hd0",
            ]);
        }

        cmd.args([
            "-kernel",
            kernel_elf.to_str().ok_or("Invalid kernel path")?,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn qemu-system-aarch64: {}", e))?;

        let stdin = child.stdin.take().ok_or("Failed to open QEMU stdin")?;
        let mut stdout = child.stdout.take().ok_or("Failed to open QEMU stdout")?;
        let (tx, rx) = mpsc::channel();

        // 后台线程持续读取串口字节流，主线程即可通过 recv_timeout 实现精确超时控制
        thread::spawn(move || {
            let mut buf = [0u8; 256];
            while let Ok(n) = stdout.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if tx.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });

        Ok(Self {
            child,
            stdin,
            rx,
            log: String::new(),
            cursor: 0,
        })
    }

    /// 等待串口新增输出中出现 `pattern`，返回从上次 cursor 到匹配末尾的切片
    fn expect(&mut self, pattern: &str, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;

        loop {
            let unread = &self.log[self.cursor..];
            if unread.contains("KERNEL PANIC:") {
                return Err(format!(
                    "Kernel panicked while waiting for {:?}!\n--- Serial tail ---\n{}",
                    pattern,
                    self.tail(1200)
                ));
            }
            if let Some(rel_pos) = unread.find(pattern) {
                let end = self.cursor + rel_pos + pattern.len();
                let chunk = self.log[self.cursor..end].to_string();
                self.cursor = end;
                return Ok(chunk);
            }

            let now = Instant::now();
            if now >= deadline {
                return Err(format!(
                    "Timeout ({:?}) waiting for {:?}\n--- Serial tail ---\n{}",
                    timeout,
                    pattern,
                    self.tail(1200)
                ));
            }

            match self.rx.recv_timeout(deadline - now) {
                Ok(bytes) => {
                    self.log.push_str(&String::from_utf8_lossy(&bytes));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(format!(
                        "QEMU exited unexpectedly while waiting for {:?}\n--- Serial tail ---\n{}",
                        pattern,
                        self.tail(1200)
                    ));
                }
            }
        }
    }

    /// 按字节限速向 PL011 发送命令行（避免超过 16B 硬件 FIFO 导致丢字），并等待下一次提示符
    fn run_cmd(&mut self, cmd: &str, timeout: Duration) -> Result<String, String> {
        for &b in cmd.as_bytes() {
            self.stdin
                .write_all(&[b])
                .map_err(|e| format!("Failed to write stdin: {}", e))?;
            let _ = self.stdin.flush();
            thread::sleep(Duration::from_millis(1));
        }
        self.stdin
            .write_all(b"\n")
            .map_err(|e| format!("Failed to write newline: {}", e))?;
        self.stdin
            .flush()
            .map_err(|e| format!("Failed to flush stdin: {}", e))?;

        let raw = self.expect(PROMPT, timeout)?;
        // 剥离第一行命令回显和末尾的提示符，只返回真实命令输出
        let body = raw
            .split_once('\n')
            .map(|(_, rest)| rest)
            .unwrap_or(&raw);
        Ok(body.strip_suffix(PROMPT).unwrap_or(body).to_string())
    }

    fn tail(&self, max_chars: usize) -> &str {
        let len = self.log.len();
        let mut start = len.saturating_sub(max_chars);
        while start < len && !self.log.is_char_boundary(start) {
            start += 1;
        }
        &self.log[start..]
    }
}

impl Drop for QemuSession {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn assert_contains(case: &str, output: &str, expected: &str) -> Result<(), String> {
    if output.contains(expected) {
        Ok(())
    } else {
        Err(format!(
            "[{}] Expected {:?} in output, got:\n{}",
            case, expected, output
        ))
    }
}

fn parse_frames_in_use(mem_output: &str) -> Result<usize, String> {
    for line in mem_output.lines() {
        if let Some(rest) = line.strip_prefix("Frames: in_use=") {
            if let Some((num_str, _)) = rest.split_once(',') {
                return num_str
                    .trim()
                    .parse::<usize>()
                    .map_err(|e| format!("Failed to parse in_use '{}': {}", num_str, e));
            }
        }
    }
    Err(format!("Could not find 'Frames: in_use=' in:\n{}", mem_output))
}

fn pass(name: &str) {
    println!("  [PASS] {}", name);
}

pub fn run_suite(root: &Path, kernel_elf: &Path, test_disk: &Path) -> Result<(), String> {
    println!("[test] Starting LajiOS automated regression suite...");
    let start = Instant::now();

    // =========================================================================
    // Phase 1: SMP 4 核完整回归测试（全新隔离测试镜像）
    // =========================================================================
    println!("[test] Phase 1: SMP 4-core full regression");
    {
        let mut qemu = QemuSession::spawn(root, kernel_elf, Some(test_disk), 4)?;
        let boot_log = qemu.expect(PROMPT, Duration::from_secs(20))?;
        assert_contains("boot-smp", &boot_log, "4 CPU core(s) online")?;
        assert_contains("boot-fs", &boot_log, "Mounted LajiFS v3")?;
        assert_contains("boot-virtio", &boot_log, "[VIRTIO-BLK] Attached disk")?;
        pass("Boot 4 cores + LajiFS v3 mount + PID 1 init -> EL0 shell");

        let mem_before = qemu.run_cmd("mem", Duration::from_secs(5))?;
        let base_frames = parse_frames_in_use(&mem_before)?;

        // 1. VFS、能力权限拦截与用户态 mmap 堆
        let out = qemu.run_cmd("hello", Duration::from_secs(10))?;
        assert_contains("hello-vfs", &out, "Write to READ-ONLY handle -> Err(PermissionDenied)")?;
        assert_contains("hello-alloc", &out, "sum(1..=100)=5050")?;
        assert_contains("hello-ok", &out, "all VFS & Capability checks passed!")?;
        pass("VFS + Capability rights + mmap user heap (hello)");

        // 2. 跨进程管道与 EOF 退出
        let out = qemu.run_cmd("echo hello lajios pipeline | upper", Duration::from_secs(10))?;
        assert_contains("pipe-eof", &out, "HELLO LAJIOS PIPELINE")?;
        pass("Pipeline stdout->stdin & PeerClosed EOF (echo | upper)");

        // 3. SMP 4 核并发调度与核间中断
        let out = qemu.run_cmd("smp_test", Duration::from_secs(20))?;
        for w in ["w1", "w2", "w3", "w4"] {
            assert_contains("smp-worker", &out, &format!("worker {}", w))?;
            assert_contains("smp-exit", &out, "exited with 0")?;
        }
        let cpu_out = qemu.run_cmd("cat /sys/cpu", Duration::from_secs(5))?;
        for c in 0..4 {
            assert_contains("sys-cpu", &cpu_out, &format!("cpu{}: online=true", c))?;
        }
        pass("SMP 4-core concurrent EL0 workers (smp_test + /sys/cpu)");

        // 4. 用户态崩溃隔离与 PID 1 自动重启 Shell
        let out = qemu.run_cmd("crash", Duration::from_secs(20))?;
        assert_contains("crash-kill", &out, "[USER FAULT] Killed process 'shell'!")?;
        assert_contains("crash-respawn", &out, "Respawning...")?;
        pass("EL0 fault isolation & PID 1 shell respawn (crash)");

        // 5. LajiFS v3 写入与文件复制（供 Phase 2 跨重启校验）
        let out = qemu.run_cmd(
            "echo persist_magic_2026 | tee /disk/persist.txt",
            Duration::from_secs(10),
        )?;
        assert_contains("disk-tee", &out, "persist_magic_2026")?;
        let _ = qemu.run_cmd("cp /etc/motd /disk/motd_cp.txt", Duration::from_secs(10))?;
        pass("LajiFS v3 file create/write/copy (tee + cp)");

        // 6. M6.3：多级目录、cd/pwd/ls、重定向 (> / <) 与三级管道
        let _ = qemu.run_cmd("mkdir /disk/home", Duration::from_secs(10))?;
        let _ = qemu.run_cmd("echo hello > /disk/home/input", Duration::from_secs(10))?;
        let _ = qemu.run_cmd(
            "cat /disk/home/input | upper > /disk/home/result",
            Duration::from_secs(10),
        )?;
        let _ = qemu.run_cmd("cd /disk/home", Duration::from_secs(5))?;
        let pwd_out = qemu.run_cmd("pwd", Duration::from_secs(5))?;
        assert_contains("m63-pwd", &pwd_out, "/disk/home")?;
        let ls_out = qemu.run_cmd("ls", Duration::from_secs(10))?;
        assert_contains("m63-ls-in", &ls_out, "input")?;
        assert_contains("m63-ls-res", &ls_out, "result")?;
        let pipe3 = qemu.run_cmd("cat < input | cat | upper", Duration::from_secs(10))?;
        assert_contains("m63-pipe3", &pipe3, "HELLO")?;
        let _ = qemu.run_cmd("cd /", Duration::from_secs(5))?;
        let _ = qemu.run_cmd("sync", Duration::from_secs(5))?;
        pass("Hierarchical dir, cd/pwd/ls, redirection (< / >) & 3-stage pipeline");

        // 6. 物理页帧回收校验（验证多进程运行与崩溃重启后无页帧泄漏）
        let mem_after = qemu.run_cmd("mem", Duration::from_secs(5))?;
        let end_frames = parse_frames_in_use(&mem_after)?;
        if end_frames > base_frames + 16 {
            return Err(format!(
                "[mem-leak] Frame leak detected: before={}, after={}\n{}",
                base_frames, end_frames, mem_after
            ));
        }
        pass(&format!(
            "Frame reclamation check (before={}, after={})",
            base_frames, end_frames
        ));

        let out = qemu.run_cmd("vm_test", Duration::from_secs(15))?;
        assert_contains("vm-test", &out, "ALL VM CHECKS PASSED!")?;
        pass("Virtual memory: demand paging, VMA split, W^X, mprotect/munmap (vm_test)");
    }

    // =========================================================================
    // Phase 2: 复用同一张 test-disk.img 重启，验证数据持久化与删除
    // =========================================================================
    println!("[test] Phase 2: Disk persistence & deletion across reboot");
    {
        let mut qemu = QemuSession::spawn(root, kernel_elf, Some(test_disk), 4)?;
        qemu.expect(PROMPT, Duration::from_secs(20))?;

        let out = qemu.run_cmd("cat /disk/persist.txt", Duration::from_secs(5))?;
        assert_contains("persist-read", &out, "persist_magic_2026")?;

        let out = qemu.run_cmd("cat /disk/motd_cp.txt", Duration::from_secs(5))?;
        assert_contains("persist-cp", &out, "Welcome to LajiOS VFS (tmpfs)!")?;

        let _ = qemu.run_cmd("rm /disk/persist.txt /disk/motd_cp.txt", Duration::from_secs(5))?;
        pass("Reboot read-back & file removal (cat + rm)");

        let out = qemu.run_cmd("cat /disk/home/result", Duration::from_secs(5))?;
        assert_contains("m63-persist", &out, "HELLO")?;
        let _ = qemu.run_cmd("rm /disk/home/input /disk/home/result", Duration::from_secs(5))?;
        let _ = qemu.run_cmd("rm /disk/home", Duration::from_secs(5))?;
    }

    // =========================================================================
    // Phase 3: 再次重启（单核 -smp 1）验证删除落盘 + 单核调度回归 (M8 结项)
    // =========================================================================
    println!("[test] Phase 3: Deletion persistence & single-core (-smp 1) regression");
    {
        let mut qemu = QemuSession::spawn(root, kernel_elf, Some(test_disk), 1)?;
        let boot_log = qemu.expect(PROMPT, Duration::from_secs(20))?;
        assert_contains("boot-smp1", &boot_log, "1 CPU core(s) online")?;

        let out = qemu.run_cmd("cat /disk/persist.txt", Duration::from_secs(5))?;
        assert_contains("persist-deleted", &out, "NotFound")?;

        let out = qemu.run_cmd("echo single_core_ok | upper", Duration::from_secs(10))?;
        assert_contains("smp1-pipe", &out, "SINGLE_CORE_OK")?;
        pass("Deletion persisted across reboot + single-core (-smp 1) online check");
    }

    // =========================================================================
    // Phase 4: 无 VirtIO 磁盘单核启动，验证嵌入式 RamDisk + LajiFS v3 读写 (M8.5.1)
    // =========================================================================
    println!("[test] Phase 4: Single-core RamDisk boot without VirtIO-blk (M8.5.1)");
    {
        let mut qemu = QemuSession::spawn(root, kernel_elf, None, 1)?;
        let boot_log = qemu.expect(PROMPT, Duration::from_secs(20))?;
        assert_contains("ramdisk-smp1", &boot_log, "1 CPU core(s) online")?;
        assert_contains("ramdisk-attach", &boot_log, "[RAMDISK] Attached embedded ramdisk")?;
        assert_contains("ramdisk-fs", &boot_log, "Mounted LajiFS v3")?;

        let _ = qemu.run_cmd("mkdir /disk/home", Duration::from_secs(10))?;
        let _ = qemu.run_cmd("echo hello > /disk/home/input", Duration::from_secs(10))?;
        let _ = qemu.run_cmd(
            "cat /disk/home/input | upper > /disk/home/result",
            Duration::from_secs(10),
        )?;
        let out = qemu.run_cmd("cat /disk/home/result", Duration::from_secs(5))?;
        assert_contains("ramdisk-m6", &out, "HELLO")?;
        pass("RamDisk boot without VirtIO disk (-smp 1) + M6 rw pipeline check");
    }

    let _ = fs::remove_file(test_disk);
    println!(
        "[test] ALL PASSED in {:.2}s!",
        start.elapsed().as_secs_f64()
    );
    Ok(())
}