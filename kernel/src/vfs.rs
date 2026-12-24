use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use hal_aarch64::sync::SpinLock;
use lajios_abi::SysError;

use crate::{kprint, kprintln};
use crate::wait_queue::WaitQueue;

static CONSOLE_RX_WAITERS: WaitQueue = WaitQueue::new();

pub fn notify_console_rx() {
    CONSOLE_RX_WAITERS.wake_all();
}

/// 虚拟文件系统节点统一接口（后续 ext2 / FAT32 / 设备文件均实现此 Trait）
pub trait VfsNode: Send + Sync {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, SysError>;
    fn write_at(&self, offset: usize, data: &[u8]) -> Result<usize, SysError>;
    fn size(&self) -> usize;
    fn truncate(&self, _new_size: usize) -> Result<(), SysError> {
        Err(SysError::NotSupported)
    }
    fn sync(&self) -> Result<(), SysError> {
        Ok(())
    }
}

/// /dev/console 字符设备节点
pub struct ConsoleNode;

impl VfsNode for ConsoleNode {
    fn read_at(&self, _offset: usize, buf: &mut [u8]) -> Result<usize, SysError> {
        if buf.is_empty() {
            return Ok(0);
        }
        Ok(CONSOLE_RX_WAITERS.wait_until(|| {
            let first = lajios_drivers::pl011::try_read_byte()?;
            buf[0] = first;
            let mut n = 1;
            while n < buf.len() {
                if let Some(b) = lajios_drivers::pl011::try_read_byte() {
                    buf[n] = b;
                    n += 1;
                } else {
                    break;
                }
            }
            Some(n)
        }))
    }

    fn write_at(&self, _offset: usize, data: &[u8]) -> Result<usize, SysError> {
        let s = core::str::from_utf8(data).map_err(|_| SysError::InvalidUtf8)?;
        kprint!("{}", s);
        Ok(data.len())
    }

    fn size(&self) -> usize {
        0
    }
}

/// tmpfs 内存文件节点
struct TmpFile {
    data: SpinLock<Vec<u8>>,
}

impl TmpFile {
    fn new(initial: &[u8]) -> Self {
        Self {
            data: SpinLock::new(initial.to_vec()),
        }
    }
}

impl VfsNode for TmpFile {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, SysError> {
        let data = self.data.lock();
        if offset >= data.len() {
            return Ok(0);
        }
        let n = (data.len() - offset).min(buf.len());
        buf[..n].copy_from_slice(&data[offset..offset + n]);
        Ok(n)
    }

    fn write_at(&self, offset: usize, src: &[u8]) -> Result<usize, SysError> {
        let mut data = self.data.lock();
        let end = offset.checked_add(src.len()).ok_or(SysError::OutOfMemory)?;
        if end > data.len() {
            data.resize(end, 0);
        }
        data[offset..end].copy_from_slice(src);
        Ok(src.len())
    }

    fn size(&self) -> usize {
        self.data.lock().len()
    }

    fn truncate(&self, new_size: usize) -> Result<(), SysError> {
        self.data.lock().resize(new_size, 0);
        Ok(())
    }
}


struct DynamicTextNode {
    content: Vec<u8>,
}

impl VfsNode for DynamicTextNode {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, SysError> {
        if offset >= self.content.len() {
            return Ok(0);
        }
        let n = (self.content.len() - offset).min(buf.len());
        buf[..n].copy_from_slice(&self.content[offset..offset + n]);
        Ok(n)
    }

    fn write_at(&self, _offset: usize, _data: &[u8]) -> Result<usize, SysError> {
        Err(SysError::PermissionDenied)
    }

    fn size(&self) -> usize {
        self.content.len()
    }
}

struct IpiTriggerNode;

impl VfsNode for IpiTriggerNode {
    fn read_at(&self, _offset: usize, _buf: &mut [u8]) -> Result<usize, SysError> {
        Err(SysError::NotSupported)
    }

    fn write_at(&self, _offset: usize, data: &[u8]) -> Result<usize, SysError> {
        crate::smp::send_ipi_all_others();
        Ok(data.len())
    }

    fn size(&self) -> usize {
        0
    }
}

static TMPFS: SpinLock<BTreeMap<String, Arc<TmpFile>>> = SpinLock::new(BTreeMap::new());

pub fn init() {
    let mut fs = TMPFS.lock();
    fs.insert(
        "/etc/motd".to_string(),
        Arc::new(TmpFile::new(b"Welcome to LajiOS VFS (tmpfs)!\n")),
    );
    kprintln!("VFS initialized (tmpfs mounted, /dev/console ready).");
}

pub fn console_node() -> Arc<dyn VfsNode> {
    Arc::new(ConsoleNode)
}

pub fn open(path: &str, create: bool) -> Result<Arc<dyn VfsNode>, SysError> {
    if path == "/sys/cpu" {
        let mut text = String::new();
        for (id, online, timer_irqs, sgi_irqs, switches) in crate::smp::stats() {
            use core::fmt::Write;
            let _ = writeln!(
                text,
                "cpu{}: online={}, timer_irqs={}, sgi_irqs={}, ctx_switches={}",
                id, online, timer_irqs, sgi_irqs, switches
            );
        }
        return Ok(Arc::new(DynamicTextNode {
            content: text.into_bytes(),
        }));
    }
    if path == "/sys/ipi" {
        return Ok(Arc::new(IpiTriggerNode));
    }
    if path == "/sys/files" {
        let mut text = String::new();
        for (name, size) in list_files() {
            use core::fmt::Write;
            let _ = writeln!(text, "{} ({} bytes)", name, size);
        }
        return Ok(Arc::new(DynamicTextNode {
            content: text.into_bytes(),
        }));
    }
    if path == "/sys/mem" {
        let (free_heap, blocks) = crate::mm::heap::stats();
        let (in_use, recycled, remaining) = crate::mm::frame::stats();
        let (ready, blocked, idle_wfi) = crate::task::stats();
        let text = alloc::format!(
            "Heap: free={} bytes, blocks={}\nFrames: in_use={}, recycled={}, remaining={}\nSched: ready={}, blocked={}, idle_wfi={}\n",
            free_heap, blocks, in_use, recycled, remaining, ready, blocked, idle_wfi
        );
        return Ok(Arc::new(DynamicTextNode {
            content: text.into_bytes(),
        }));
    }
    if path == "/dev/console" {
        return Ok(console_node());
    }
    if let Some(disk_name) = path.strip_prefix("/disk/") {
        return crate::fs::open(disk_name, create);
    }
    if !path.starts_with('/') {
        return Err(SysError::NotFound);
    }

    let mut fs = TMPFS.lock();
    if let Some(file) = fs.get(path) {
        return Ok(Arc::clone(file) as Arc<dyn VfsNode>);
    }

    if create {
        let file = Arc::new(TmpFile::new(&[]));
        fs.insert(path.to_string(), Arc::clone(&file));
        Ok(file as Arc<dyn VfsNode>)
    } else {
        Err(SysError::NotFound)
    }
}

pub fn remove(path: &str) -> Result<(), SysError> {
    if let Some(disk_name) = path.strip_prefix("/disk/") {
        return crate::fs::remove(disk_name);
    }
    if TMPFS.lock().remove(path).is_some() {
        Ok(())
    } else {
        Err(SysError::NotFound)
    }
}

/// 列出 tmpfs 中的所有文件及大小（供 Shell `ls` 命令查看）
pub fn list_files() -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = TMPFS
        .lock()
        .iter()
        .map(|(k, v)| (k.clone(), v.size()))
        .collect();
    for (name, size) in crate::fs::list_files() {
        out.push((alloc::format!("/disk/{}", name), size));
    }
    out
}

pub fn mkdir(path: &str) -> Result<(), SysError> {
    if let Some(disk_rel) = path.strip_prefix("/disk/") {
        return crate::fs::mkdir(disk_rel);
    }
    Err(SysError::NotSupported)
}

pub fn sync() -> Result<(), SysError> {
    crate::fs::sync()
}

/// 将相对/绝对路径结合 cwd 规范化为标准绝对路径（处理 '.'、'..' 与多余 '/'）
pub fn resolve_path(cwd: &str, raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    if !raw.starts_with('/') {
        for seg in cwd.split('/').filter(|s| !s.is_empty()) {
            parts.push(seg);
        }
    }
    for seg in raw.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        "/".to_string()
    } else {
        let mut out = String::new();
        for p in parts {
            out.push('/');
            out.push_str(p);
        }
        out
    }
}

/// 查询路径元信息，返回 (is_dir, size)
pub fn stat(path: &str) -> Result<(bool, usize), SysError> {
    match path {
        "/" | "/etc" | "/sys" | "/dev" => Ok((true, 0)),
        "/disk" => crate::fs::stat(""),
        "/dev/console" | "/sys/ipi" => Ok((false, 0)),
        "/sys/cpu" | "/sys/files" | "/sys/mem" => Ok((false, 0)),
        _ => {
            if let Some(disk_rel) = path.strip_prefix("/disk/") {
                return crate::fs::stat(disk_rel);
            }
            if let Some(f) = TMPFS.lock().get(path) {
                return Ok((false, f.size()));
            }
            Err(SysError::NotFound)
        }
    }
}

/// 读取指定目录的直接子项，返回 (name, is_dir, size)
pub fn read_dir(path: &str) -> Result<Vec<(String, bool, usize)>, SysError> {
    if path == "/disk" {
        return crate::fs::list_dir("");
    }
    if let Some(disk_rel) = path.strip_prefix("/disk/") {
        return crate::fs::list_dir(disk_rel);
    }

    match path {
        "/" => {
            let mut out = alloc::vec![
                ("dev".to_string(), true, 0),
                ("disk".to_string(), true, 0),
                ("etc".to_string(), true, 0),
                ("sys".to_string(), true, 0),
            ];
            for (k, v) in TMPFS.lock().iter() {
                if let Some(rest) = k.strip_prefix('/') {
                    if !rest.is_empty() && !rest.contains('/') {
                        out.push((rest.to_string(), false, v.size()));
                    }
                }
            }
            Ok(out)
        }
        "/dev" => Ok(alloc::vec![("console".to_string(), false, 0)]),
        "/sys" => Ok(alloc::vec![
            ("cpu".to_string(), false, 0),
            ("files".to_string(), false, 0),
            ("ipi".to_string(), false, 0),
            ("mem".to_string(), false, 0),
        ]),
        "/etc" => {
            let mut out = Vec::new();
            for (k, v) in TMPFS.lock().iter() {
                if let Some(rest) = k.strip_prefix("/etc/") {
                    if !rest.is_empty() && !rest.contains('/') {
                        out.push((rest.to_string(), false, v.size()));
                    }
                }
            }
            Ok(out)
        }
        _ => {
            if TMPFS.lock().contains_key(path) {
                Err(SysError::NotDir)
            } else {
                Err(SysError::NotFound)
            }
        }
    }
}