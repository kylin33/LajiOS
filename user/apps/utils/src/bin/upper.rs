#![no_std]
#![no_main]

use liblaji::{STDOUT_HANDLE, SysError, entry, read_stdin, write_handle};

entry!(main);

fn main() -> i32 {
    let mut buf = [0u8; 256];
    loop {
        match read_stdin(&mut buf) {
            Ok(0) | Err(SysError::PeerClosed) => return 0,
            Ok(n) => {
                for b in &mut buf[..n] {
                    b.make_ascii_uppercase();
                }
                if write_handle(STDOUT_HANDLE, &buf[..n]).is_err() {
                    return -1;
                }
            }
            Err(_) => return -1,
        }
    }
}