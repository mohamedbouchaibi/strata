//! The other end of cap-check's endpoint. For each command it checks what it
//! received and replies with one byte: 1 if as expected, 0 if not.
#![no_std]
#![no_main]

use ulib::abi::{err, initial_handle, kind, rights};
use ulib::println;
use ulib::sys::{self, CapInfo};

ulib::entry!(main);

const EP: usize = initial_handle(1);

fn main() -> i32 {
    let mut ok = true;
    // Derived for it by the kernel: badged, SEND|RECV, no GRANT.
    let own = sys::cap_info(EP);
    let want = CapInfo {
        kind: kind::ENDPOINT,
        rights: rights::SEND | rights::RECV,
        badge: 77,
    };
    if own != Ok(want) || sys::cap_derive(EP, rights::SEND, 0) != Err(err::EPERM) {
        println!("cap-peer: FAIL own capability: {:?}", own);
        ok = false;
    }
    let mut copy = 0;
    let mut buf = [0u8; 16];
    loop {
        let m = match sys::recv(EP, &mut buf) {
            Ok(m) => m,
            Err(e) => {
                println!("cap-peer: FAIL recv: {}", e);
                return 1;
            }
        };
        let cmd = &buf[..m.len];
        let good = match cmd {
            b"copy" => {
                copy = m.cap;
                let want = CapInfo {
                    kind: kind::ENDPOINT,
                    rights: rights::SEND | rights::GRANT,
                    badge: 5,
                };
                m.badge == 0 && sys::cap_info(m.cap) == Ok(want)
            }
            b"move" => {
                let want = CapInfo {
                    kind: kind::ENDPOINT,
                    rights: rights::SEND,
                    badge: 9,
                };
                sys::cap_info(m.cap) == Ok(want) && sys::cap_delete(m.cap) == 0
            }
            b"stale?" => sys::cap_info(copy) == Err(err::ESTALE),
            b"bye" => break,
            _ => false,
        };
        if !good {
            println!("cap-peer: FAIL on {:?}", core::str::from_utf8(cmd));
            ok = false;
        }
        if sys::send(EP, &[good as u8], 0, 0) != 0 {
            println!("cap-peer: FAIL reply");
            return 1;
        }
    }
    if ok {
        println!("cap-peer: ok");
        0
    } else {
        1
    }
}
