#![no_std]
#![no_main]

use liblaji::{Channel, IPC_HANDLE, SysError, entry, uprintln};

entry!(main);

fn main() -> i32 {
    let ch = Channel::from_raw(IPC_HANDLE);
    let mut buf = [0u8; 128];

    uprintln!("[IPC Server] Ready, waiting for messages...");
    loop {
        match ch.recv(&mut buf) {
            Ok(n) => {
                let msg = core::str::from_utf8(&buf[..n]).unwrap_or("<non-utf8>");
                uprintln!("[IPC Server] Received: '{}'", msg);
                let _ = ch.send(b"pong from EL0 server");
            }
            Err(SysError::PeerClosed) => {
                uprintln!("[IPC Server] Peer closed channel, shutting down.");
                return 0;
            }
            Err(e) => {
                uprintln!("[IPC Server] Error: {:?}", e);
                return -1;
            }
        }
    }
}