#![no_std]

use core::ops::BitOr;

pub const STDIN_HANDLE: u32 = 0;
pub const STDOUT_HANDLE: u32 = 1;
pub const CONSOLE_HANDLE: u32 = STDOUT_HANDLE;
pub const IPC_HANDLE: u32 = 2;
/// 传给 Spawn 的 stdin/stdout 参数，表示继承父进程当前对应句柄
pub const INHERIT_HANDLE: u32 = u32::MAX;

/// LajiOS Native 系统调用号
#[repr(u64)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SyscallId {
    Write = 1,
    GetTicks = 2,
    Exit = 3,
    Read = 4,
    Open = 5,
    Close = 6,
    Spawn = 7,
    Wait = 8,
    Mmap = 9,
    CreateChannel = 10,
    Remove = 11,
    GetCpu = 12,
    Munmap = 13,
    Mprotect = 14,
    Mkdir = 15,
    Truncate = 16,
    Sync = 17,
    Stat = 18,
    ReadDir = 19,
    GetCwd = 20,
    ChDir = 21,
}

impl TryFrom<u64> for SyscallId {
    type Error = SysError;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Write),
            2 => Ok(Self::GetTicks),
            3 => Ok(Self::Exit),
            4 => Ok(Self::Read),
            5 => Ok(Self::Open),
            6 => Ok(Self::Close),
            7 => Ok(Self::Spawn),
            8 => Ok(Self::Wait),
            9 => Ok(Self::Mmap),
            10 => Ok(Self::CreateChannel),
            11 => Ok(Self::Remove),
            12 => Ok(Self::GetCpu),
            13 => Ok(Self::Munmap),
            14 => Ok(Self::Mprotect),
            15 => Ok(Self::Mkdir),
            16 => Ok(Self::Truncate),
            17 => Ok(Self::Sync),
            18 => Ok(Self::Stat),
            19 => Ok(Self::ReadDir),
            20 => Ok(Self::GetCwd),
            21 => Ok(Self::ChDir),
            _ => Err(SysError::InvalidSyscall),
        }
    }
}

/// 句柄能力权限位（Capability Rights）
#[repr(transparent)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Rights(u32);

impl Rights {
    pub const NONE: Self = Self(0);
    pub const READ: Self = Self(1 << 0);
    pub const WRITE: Self = Self(1 << 1);
    pub const DUPLICATE: Self = Self(1 << 2);

    pub const fn from_bits(bits: u32) -> Self {
        Self(bits & (Self::READ.0 | Self::WRITE.0 | Self::DUPLICATE.0))
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl BitOr for Rights {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

/// 虚拟内存页保护权限（用于 mprotect 与 VMA）
#[repr(transparent)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ProtFlags(u32);

impl ProtFlags {
    pub const NONE: Self = Self(0);
    pub const READ: Self = Self(1 << 0);
    pub const WRITE: Self = Self(1 << 1);
    pub const EXEC: Self = Self(1 << 2);

    pub const fn from_bits(bits: u32) -> Self {
        Self(bits & (Self::READ.0 | Self::WRITE.0 | Self::EXEC.0))
    }

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }
}

impl BitOr for ProtFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

/// 统一系统调用错误码
#[repr(i64)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SysError {
    InvalidSyscall = -1,
    InvalidPointer = -2,
    InvalidUtf8 = -3,
    PermissionDenied = -4,
    NotFound = -5,
    OutOfMemory = -6,
    InvalidHandle = -7,
    NotSupported = -8,
    PeerClosed = -9,
    InvalidArg = -10,
    NoSpace = -11,
    AlreadyExists = -12,
    NotDir = -13,
    IsDir = -14,
    NotEmpty = -15,
}

impl SysError {
    pub const fn as_raw(self) -> i64 {
        self as i64
    }

    pub const fn from_raw(raw: i64) -> Option<Self> {
        match raw {
            -1 => Some(Self::InvalidSyscall),
            -2 => Some(Self::InvalidPointer),
            -3 => Some(Self::InvalidUtf8),
            -4 => Some(Self::PermissionDenied),
            -5 => Some(Self::NotFound),
            -6 => Some(Self::OutOfMemory),
            -7 => Some(Self::InvalidHandle),
            -8 => Some(Self::NotSupported),
            -9 => Some(Self::PeerClosed),
            -10 => Some(Self::InvalidArg),
            -11 => Some(Self::NoSpace),
            -12 => Some(Self::AlreadyExists),
            -13 => Some(Self::NotDir),
            -14 => Some(Self::IsDir),
            -15 => Some(Self::NotEmpty),
            _ => None,
        }
    }
}

pub const fn encode_result(res: Result<usize, SysError>) -> u64 {
    match res {
        Ok(val) => val as u64,
        Err(err) => err.as_raw() as u64,
    }
}

pub const fn decode_result(raw: u64) -> Result<usize, SysError> {
    let signed = raw as i64;
    if signed < 0 {
        match SysError::from_raw(signed) {
            Some(err) => Err(err),
            None => Err(SysError::InvalidSyscall),
        }
    } else {
        Ok(raw as usize)
    }
}

/// 文件/目录元信息（由 SYS_STAT 写入用户态缓冲区）
#[repr(C)]
#[derive(Copy, Clone, Debug, Default)]
pub struct StatInfo {
    pub is_dir: u32,
    pub _pad: u32,
    pub size: u64,
}

/// 目录项结构（64 字节固定大小，由 SYS_READDIR 批量写入用户态数组）
#[repr(C)]
#[derive(Copy, Clone, Debug)]
pub struct DirEntryInfo {
    pub is_dir: u32,
    pub size: u32,
    pub name_len: u32,
    pub name: [u8; 52],
}

impl DirEntryInfo {
    pub const fn empty() -> Self {
        Self {
            is_dir: 0,
            size: 0,
            name_len: 0,
            name: [0; 52],
        }
    }

    pub fn name_str(&self) -> &str {
        let len = (self.name_len as usize).min(self.name.len());
        core::str::from_utf8(&self.name[..len]).unwrap_or("")
    }
}