#![no_std]
#![no_main]

use liblaji::{args, entry, uprintln};

entry!(main);

fn main() -> i32 {
    uprintln!("{}", args());
    0
}