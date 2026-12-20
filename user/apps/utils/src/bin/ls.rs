#![no_std]
#![no_main]

use liblaji::{File, Rights, STDOUT_HANDLE, entry, uprintln, write_handle};

entry!(main);

fn main() -> i32 {
    let file = match File::open("/sys/files", Rights::READ, false) {
        Ok(f) => f,
        Err(e) => {
            uprintln!("ls: cannot open /sys/files: {:?}", e);
            return -1;
        }
    };

    let mut buf = [0u8; 256];
    loop {
        match file.read(&mut buf) {
            Ok(0) => return 0,
            Ok(n) => {
                if write_handle(STDOUT_HANDLE, &buf[..n]).is_err() {
                    return -1;
                }
            }
            Err(e) => {
                uprintln!("ls: read error: {:?}", e);
                return -1;
            }
        }
    }
}