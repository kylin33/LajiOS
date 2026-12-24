use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicBool, Ordering};

use hal_aarch64::sync::SpinLock;
use lajios_abi::{Rights, STDIN_HANDLE, STDOUT_HANDLE, SysError};

use crate::vfs::{self, VfsNode};
use crate::ipc::ChannelEndpoint;

/// 打开后的文件会话（维护独立读写偏移量）
pub struct OpenFile {
    node: Arc<dyn VfsNode>,
    offset: SpinLock<usize>,
    dirty: AtomicBool,
}

impl OpenFile {
    pub fn new(node: Arc<dyn VfsNode>) -> Self {
        Self {
            node,
            offset: SpinLock::new(0),
            dirty: AtomicBool::new(false),
        }
    }

    pub fn read(&self, buf: &mut [u8]) -> Result<usize, SysError> {
        let mut off = self.offset.lock();
        let n = self.node.read_at(*off, buf)?;
        *off += n;
        Ok(n)
    }

    pub fn write(&self, data: &[u8]) -> Result<usize, SysError> {
        let mut off = self.offset.lock();
        let n = self.node.write_at(*off, data)?;
        *off += n;
        self.dirty.store(true, Ordering::Relaxed);
        Ok(n)
    }

    pub fn truncate(&self, new_size: usize) -> Result<(), SysError> {
        self.node.truncate(new_size)?;
        let mut off = self.offset.lock();
        if *off > new_size {
            *off = new_size;
        }
        self.dirty.store(false, Ordering::Relaxed);
        Ok(())
    }
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        if self.dirty.load(Ordering::Relaxed) {
            let _ = self.node.sync();
        }
    }
}

/// 统一内核对象枚举（M3B 将在此扩展 Channel 通信对象）
#[derive(Clone)]
pub enum KernelObject {
    File(Arc<OpenFile>),
    Channel(Arc<ChannelEndpoint>),
}

struct HandleEntry {
    object: KernelObject,
    rights: Rights,
}

/// 进程级能力句柄表
pub struct HandleTable {
    entries: BTreeMap<u32, HandleEntry>,
    next_id: u32,
}

impl HandleTable {
    pub fn new_with_console() -> Self {
        let console = KernelObject::File(Arc::new(OpenFile::new(vfs::console_node())));
        Self::new_with_io(console.clone(), console)
    }

    pub fn new_with_io(stdin: KernelObject, stdout: KernelObject) -> Self {
        let mut entries = BTreeMap::new();
        entries.insert(
            STDIN_HANDLE,
            HandleEntry {
                object: stdin,
                rights: Rights::READ | Rights::DUPLICATE,
            },
        );
        entries.insert(
            STDOUT_HANDLE,
            HandleEntry {
                object: stdout,
                rights: Rights::WRITE | Rights::DUPLICATE,
            },
        );
        Self {
            entries,
            next_id: STDOUT_HANDLE + 1,
        }
    }

    pub fn insert(&mut self, object: KernelObject, rights: Rights) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        self.entries.insert(id, HandleEntry { object, rights });
        id
    }

    pub fn insert_fixed(&mut self, handle: u32, object: KernelObject, rights: Rights) {
        self.entries.insert(handle, HandleEntry { object, rights });
        if self.next_id <= handle {
            self.next_id = handle + 1;
        }
    }

    /// 查找句柄并强制校验所需能力权限
    pub fn get(&self, handle: u32, required: Rights) -> Result<KernelObject, SysError> {
        let entry = self.entries.get(&handle).ok_or(SysError::InvalidHandle)?;
        if !entry.rights.contains(required) {
            return Err(SysError::PermissionDenied);
        }
        Ok(entry.object.clone())
    }

    pub fn close(&mut self, handle: u32) -> Result<(), SysError> {
        self.entries
            .remove(&handle)
            .map(|_| ())
            .ok_or(SysError::InvalidHandle)
    }
}