#![no_std]
#![no_main]

extern crate alloc;

use alloc::vec;
use liblaji::{DirEntryInfo, args, entry, read_dir, uprintln};

entry!(main);

fn main() -> i32 {
    let arg = args().trim();
    let target = if arg.is_empty() { "." } else { arg };

    let mut entries = vec![DirEntryInfo::empty(); 64];
    match read_dir(target, &mut entries) {
        Ok(n) => {
            for ent in &entries[..n] {
                if ent.is_dir != 0 {
                    uprintln!("{}/", ent.name_str());
                } else {
                    uprintln!("{} ({} bytes)", ent.name_str(), ent.size);
                }
            }
            0
        }
        Err(e) => {
            uprintln!("ls: cannot read '{}': {:?}", target, e);
            -1
        }
    }
}