#![no_std]
#![no_main]

use liblaji::{Channel, IPC_HANDLE, entry, uprintln};

entry!(main);

fn main() -> i32 {
    let ch = Channel::from_raw(IPC_HANDLE);
    let mut buf = [0u8; 128];

    for msg in ["ping #1", "ping #2", "ping #3"] {
        uprintln!("[IPC Client] Sending: '{}'", msg);
        ch.send(msg.as_bytes()).expect("send failed");

        let n = ch.recv(&mut buf).expect("recv failed");
        let reply = core::str::from_utf8(&buf[..n]).unwrap_or("<non-utf8>");
        uprintln!("[IPC Client] Got reply: '{}'", reply);
    }

    uprintln!("[IPC Client] Done, closing channel.");
    0
}