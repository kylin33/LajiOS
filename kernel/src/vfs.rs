use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use hal_aarch64::sync::SpinLock;
use lajios_abi::SysError;

use crate::{kprint, kprintln};

/// 虚拟文件系统节点统一接口（后续 ext2 / FAT32 / 设备文件均实现此 Trait）
pub trait VfsNode: Send + Sync {
    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<usize, SysError>;
    fn write_at(&self, offset: usize, data: &[u8]) -> Result<usize, SysError>;
    fn size(&self) -> usize;
}

/// /dev/console 字符设备节点
pub struct ConsoleNode;

impl VfsNode for ConsoleNode {
    fn read_at(&self, _offset: usize, _buf: &mut [u8]) -> Result<usize, SysError> {
        Err(SysError::NotSupported)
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
    if path == "/dev/console" {
        return Ok(console_node());
    }
    if let Some(disk_name) = path.strip_prefix("/disk/") {
        if create {
            return Err(SysError::PermissionDenied);
        }
        return crate::fs::open(disk_name);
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