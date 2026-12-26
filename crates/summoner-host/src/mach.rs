//! The mach channel thread: workgroup ports arrive here as mach messages carrying the `workgroup.attach` token.
//!
//! `summoner-sys::workgroup` wraps `os_workgroup_create_with_port` and `os_workgroup_join`, but the pinned
//! `runecraft-ipc 0.4.1` keeps `MachSend::raw` `pub(crate)` and this crate enforces `#![forbid(unsafe_code)]`.
//! Until `runecraft-ipc` exposes a public raw-port accessor (and the host application supplies a device workgroup
//! port), each chain thread counts as a time-constraint-only fallback and `joined` stays false.
use crate::host::Shared;
use crate::wire;
use runecraft_ipc::bridge::MachReceive;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use summoner_proto::codec::{self, kind};
use summoner_proto::layout::P_WG_FALLBACKS;

pub fn channel_thread(rx: Arc<MachReceive>, sh: Arc<Shared>) {
    loop {
        match rx.recv(1000) {
            Ok(m) => {
                let ok = m.port.is_some();
                if ok && let Some(p) = sh.page() {
                    let n = sh.chain_count() as u64;
                    p.word64(P_WG_FALLBACKS)
                        .fetch_add(n.max(1), Ordering::Relaxed);
                }
                let r = codec::WorkgroupAttached::new(m.token, ok, false);
                wire::event(&sh.w, kind::WORKGROUP_ATTACHED, &r, &[]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}
