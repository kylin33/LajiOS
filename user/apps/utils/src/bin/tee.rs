#![no_std]
#![no_main]

use liblaji::{
    File, Rights, STDOUT_HANDLE, SysError, args, entry, read_stdin, remove, uprintln, write_handle,
};

entry!(main);

fn main() -> i32 {
    let path = args().trim();
    if path.is_empty() {
        uprintln!("Usage: tee <path>");
        return -1;
    }

    let _ = remove(path);
    let file = match File::open(path, Rights::WRITE, true) {
        Ok(f) => f,
        Err(e) => {
            uprintln!("tee: cannot create '{}': {:?}", path, e);
            return -1;
        }
    };

    let mut buf = [0u8; 512];
    loop {
        match read_stdin(&mut buf) {
            Ok(0) | Err(SysError::PeerClosed) => return 0,
            Ok(n) => {
                if let Err(e) = file.write(&buf[..n]) {
                    uprintln!("tee: write '{}' failed: {:?}", path, e);
                    return -1;
                }
                if write_handle(STDOUT_HANDLE, &buf[..n]).is_err() {
                    return -1;
                }
            }
            Err(e) => {
                uprintln!("tee: stdin error: {:?}", e);
                return -1;
            }
        }
    }
}