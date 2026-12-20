#![no_std]
#![no_main]

use liblaji::{File, Rights, STDOUT_HANDLE, SysError, args, entry, read_stdin, uprintln, write_handle};

entry!(main);

fn main() -> i32 {
    let arg = args().trim();
    let mut buf = [0u8; 512];

    if arg.is_empty() {
        loop {
            match read_stdin(&mut buf) {
                Ok(0) | Err(SysError::PeerClosed) => return 0,
                Ok(n) => {
                    if write_handle(STDOUT_HANDLE, &buf[..n]).is_err() {
                        return -1;
                    }
                }
                Err(e) => {
                    uprintln!("cat: stdin error: {:?}", e);
                    return -1;
                }
            }
        }
    }

    let mut status = 0;
    for path in arg.split_whitespace() {
        match File::open(path, Rights::READ, false) {
            Ok(file) => loop {
                match file.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if write_handle(STDOUT_HANDLE, &buf[..n]).is_err() {
                            return -1;
                        }
                    }
                    Err(e) => {
                        uprintln!("cat: read '{}' failed: {:?}", path, e);
                        status = -1;
                        break;
                    }
                }
            },
            Err(e) => {
                uprintln!("cat: cannot open '{}': {:?}", path, e);
                status = -1;
            }
        }
    }
    status
}