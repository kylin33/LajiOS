#![no_std]

/// LajiOS Native 系统调用号（内核与用户态共用，编译器保证永不漂移）
#[repr(u64)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SyscallId {
    Write = 1,
    GetTicks = 2,
    Exit = 3,
}

impl TryFrom<u64> for SyscallId {
    type Error = SysError;

    fn try_from(value: u64) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Write),
            2 => Ok(Self::GetTicks),
            3 => Ok(Self::Exit),
            _ => Err(SysError::InvalidSyscall),
        }
    }
}

/// 统一系统调用错误码（负数通过 x0 跨特权级传递）
#[repr(i64)]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SysError {
    InvalidSyscall = -1,
    InvalidPointer = -2,
    InvalidUtf8 = -3,
    PermissionDenied = -4,
    NotFound = -5,
    OutOfMemory = -6,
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
            _ => None,
        }
    }
}

/// 内核侧：将 Result 编码进 x0 寄存器
pub const fn encode_result(res: Result<usize, SysError>) -> u64 {
    match res {
        Ok(val) => val as u64,
        Err(err) => err.as_raw() as u64,
    }
}

/// 用户态侧：将 x0 寄存器解码为 Rust Result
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