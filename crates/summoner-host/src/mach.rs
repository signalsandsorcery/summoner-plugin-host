//! The mach channel thread: workgroup ports arrive here as mach messages carrying the `workgroup.attach` token.
//!
//! On macOS, `channel_thread` turns the received send right into a retained [`summoner_sys::workgroup::Workgroup`]
//! via `Workgroup::from_port` (using `MachSend::as_raw_port` without taking ownership, so `MachSend::drop` still
//! deallocates the port once) and publishes it into [`WorkgroupHub`]. Each non-render chain thread holds a
//! [`ChainWorkgroup`] and joins the latest generation from its loop, leaving any previous workgroup first and
//! updating `P_WG_JOINED` / `P_WG_FALLBACKS` on the child page. Stand-in ports that name no workgroup (and
//! non-macOS targets) leave `joined` false and count a fallback.
use crate::host::Shared;
use crate::wire;
use runecraft_ipc::bridge::MachReceive;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use summoner_proto::codec::{self, kind};
use summoner_proto::layout::P_WG_FALLBACKS;
#[cfg(target_os = "macos")]
use summoner_proto::layout::P_WG_JOINED;
use summoner_rt::region::ChildPage;

/// Retains every installed `os_workgroup` for the process lifetime and publishes a monotonic generation so realtime
/// chain threads can check for updates with a single atomic load.
#[cfg(target_os = "macos")]
pub struct WorkgroupHub {
    generation: std::sync::atomic::AtomicU64,
    groups: std::sync::Mutex<Vec<Arc<summoner_sys::workgroup::Workgroup>>>,
}

#[cfg(target_os = "macos")]
impl WorkgroupHub {
    /// Create an empty hub (generation 0, no workgroup installed).
    pub fn new() -> Self {
        Self {
            generation: std::sync::atomic::AtomicU64::new(0),
            groups: std::sync::Mutex::new(Vec::new()),
        }
    }

    /// Retain `wg` for the process lifetime and bump the generation.
    pub fn install(&self, wg: summoner_sys::workgroup::Workgroup) -> u64 {
        let mut groups = self.groups.lock().unwrap();
        groups.push(Arc::new(wg));
        let next = groups.len() as u64;
        self.generation.store(next, Ordering::Release);
        next
    }

    /// The current generation (0 before any workgroup is installed).
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Non-blocking fetch of the latest installed workgroup and its generation for a realtime chain thread.
    pub fn try_latest(&self) -> Option<(u64, Arc<summoner_sys::workgroup::Workgroup>)> {
        let groups = self.groups.try_lock().ok()?;
        let last = groups.last()?;
        Some((self.generation.load(Ordering::Acquire), Arc::clone(last)))
    }
}

/// No-op workgroup hub on non-macOS targets.
#[cfg(not(target_os = "macos"))]
pub struct WorkgroupHub;

#[cfg(not(target_os = "macos"))]
impl WorkgroupHub {
    /// Create a no-op hub.
    pub fn new() -> Self {
        Self
    }
}

/// Per-chain-thread membership state for the host process's current audio workgroup.
#[cfg(target_os = "macos")]
pub struct ChainWorkgroup {
    joined_gen: u64,
    token: Option<summoner_sys::workgroup::JoinToken>,
}

#[cfg(target_os = "macos")]
impl ChainWorkgroup {
    /// Start unjoined at generation 0.
    pub fn new() -> Self {
        Self {
            joined_gen: 0,
            token: None,
        }
    }

    /// Follow `hub` if its generation moved: leave the previous workgroup (if any) and join the latest one,
    /// updating `P_WG_JOINED` / `P_WG_FALLBACKS` on `page`.
    pub fn sync(&mut self, hub: &WorkgroupHub, page: &ChildPage) {
        if hub.generation() == self.joined_gen {
            return;
        }
        let Some((generation, wg)) = hub.try_latest() else {
            return;
        };
        if generation == self.joined_gen {
            return;
        }
        self.leave(page);
        match wg.join() {
            Ok(tok) => {
                self.token = Some(tok);
                self.joined_gen = generation;
                page.word64(P_WG_JOINED).fetch_add(1, Ordering::Relaxed);
            }
            Err(_) => {
                self.joined_gen = generation;
                page.word64(P_WG_FALLBACKS).fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    /// Leave the current workgroup if joined and decrement `P_WG_JOINED`.
    pub fn leave(&mut self, page: &ChildPage) {
        if self.token.take().is_some() {
            page.word64(P_WG_JOINED).fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// No-op per-chain workgroup state on non-macOS targets.
#[cfg(not(target_os = "macos"))]
pub struct ChainWorkgroup;

#[cfg(not(target_os = "macos"))]
impl ChainWorkgroup {
    /// Create a no-op membership state.
    pub fn new() -> Self {
        Self
    }

    /// No-op on non-macOS targets.
    pub fn sync(&mut self, _hub: &WorkgroupHub, _page: &ChildPage) {}

    /// No-op on non-macOS targets.
    pub fn leave(&mut self, _page: &ChildPage) {}
}

pub fn channel_thread(rx: Arc<MachReceive>, sh: Arc<Shared>) {
    loop {
        match rx.recv(1000) {
            Ok(m) => {
                let ok = m.port.is_some();
                #[cfg(target_os = "macos")]
                let joined = if let Some(port) = m.port.as_ref()
                    && let Some(wg) = summoner_sys::workgroup::Workgroup::from_port(
                        c"summoner-host",
                        port.as_raw_port(),
                    ) {
                    sh.workgroup.install(wg);
                    true
                } else {
                    false
                };
                #[cfg(not(target_os = "macos"))]
                let joined = false;
                if ok
                    && !joined
                    && let Some(p) = sh.page()
                {
                    let n = sh.chain_count() as u64;
                    p.word64(P_WG_FALLBACKS)
                        .fetch_add(n.max(1), Ordering::Relaxed);
                }
                let r = codec::WorkgroupAttached::new(m.token, ok, joined);
                wire::event(&sh.w, kind::WORKGROUP_ATTACHED, &r, &[]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(_) => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use summoner_sys::workgroup::Workgroup;

    #[test]
    fn chain_workgroup_joins_rejoins_and_leaves_updating_page_counters() {
        let (page, _obj) = ChildPage::create().expect("child page");
        let hub = Arc::new(WorkgroupHub::new());
        let wg1 = Workgroup::parallel(c"summoner-test-1").expect("parallel workgroup 1");
        let wg2 = Workgroup::parallel(c"summoner-test-2").expect("parallel workgroup 2");
        assert_eq!(hub.install(wg1), 1);

        let page = Arc::new(page);
        let (tx_ready, rx_ready) = std::sync::mpsc::channel();
        let (tx_go, rx_go) = std::sync::mpsc::channel();

        let hub_t = Arc::clone(&hub);
        let page_t = Arc::clone(&page);
        let handle = std::thread::spawn(move || {
            let mut chain_wg = ChainWorkgroup::new();
            chain_wg.sync(&hub_t, &page_t);
            assert_eq!(page_t.word64(P_WG_JOINED).load(Ordering::Relaxed), 1);
            assert_eq!(page_t.word64(P_WG_FALLBACKS).load(Ordering::Relaxed), 0);

            // Re-sync at the same generation is a no-op.
            chain_wg.sync(&hub_t, &page_t);
            assert_eq!(page_t.word64(P_WG_JOINED).load(Ordering::Relaxed), 1);

            tx_ready.send(()).unwrap();
            rx_go.recv().unwrap();

            // Re-sync after installing a second workgroup leaves the first and joins the second.
            chain_wg.sync(&hub_t, &page_t);
            assert_eq!(page_t.word64(P_WG_JOINED).load(Ordering::Relaxed), 1);
            assert_eq!(page_t.word64(P_WG_FALLBACKS).load(Ordering::Relaxed), 0);

            chain_wg.leave(&page_t);
            assert_eq!(page_t.word64(P_WG_JOINED).load(Ordering::Relaxed), 0);
        });

        rx_ready.recv().unwrap();
        assert_eq!(hub.install(wg2), 2);
        tx_go.send(()).unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn chain_workgroup_counts_fallback_when_join_fails() {
        let (page, _obj) = ChildPage::create().expect("child page");
        let hub = Arc::new(WorkgroupHub::new());
        let wg = Workgroup::parallel(c"summoner-test-cancelled").expect("parallel workgroup");
        wg.cancel();
        assert_eq!(hub.install(wg), 1);

        let page = Arc::new(page);
        let hub_t = Arc::clone(&hub);
        let page_t = Arc::clone(&page);
        std::thread::spawn(move || {
            let mut chain_wg = ChainWorkgroup::new();
            chain_wg.sync(&hub_t, &page_t);
            assert_eq!(page_t.word64(P_WG_JOINED).load(Ordering::Relaxed), 0);
            assert_eq!(page_t.word64(P_WG_FALLBACKS).load(Ordering::Relaxed), 1);
        })
        .join()
        .unwrap();
    }
}
