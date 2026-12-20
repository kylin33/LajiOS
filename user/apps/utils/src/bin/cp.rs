#![no_std]
#![no_main]

use liblaji::{File, Rights, args, entry, remove, uprintln};

entry!(main);

fn main() -> i32 {
    let mut it = args().split_whitespace();
    let (Some(src_path), Some(dst_path), None) = (it.next(), it.next(), it.next()) else {
        uprintln!("Usage: cp <src> <dst>");
        return -1;
    };

    if src_path == dst_path {
        uprintln!("cp: source and destination are identical");
        return -1;
    }

    let src = match File::open(src_path, Rights::READ, false) {
        Ok(f) => f,
        Err(e) => {
            uprintln!("cp: cannot open '{}': {:?}", src_path, e);
            return -1;
        }
    };

    let _ = remove(dst_path);
    let dst = match File::open(dst_path, Rights::WRITE, true) {
        Ok(f) => f,
        Err(e) => {
            uprintln!("cp: cannot create '{}': {:?}", dst_path, e);
            return -1;
        }
    };

    let mut buf = [0u8; 1024];
    loop {
        match src.read(&mut buf) {
            Ok(0) => return 0,
            Ok(n) => {
                if let Err(e) = dst.write(&buf[..n]) {
                    uprintln!("cp: write '{}' failed: {:?}", dst_path, e);
                    return -1;
                }
            }
            Err(e) => {
                uprintln!("cp: read '{}' failed: {:?}", src_path, e);
                return -1;
            }
        }
    }
}