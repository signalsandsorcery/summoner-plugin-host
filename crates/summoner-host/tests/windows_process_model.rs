//! The Windows host's process model, natively, with this test as the host application: the floor's channel pair and
//! spawn (the supervisor's own path), hand-built frames, and the child's handles read from outside.
//!
//! - Outside a kill-on-close job the host refuses before reading a byte: exit 3 with its own line. Mutation
//!   `--cfg mutant_job_unchecked` (the check skipped) fails it.
//! - Nothing is inherited: an inheritable handle of this process is not in the child.
//! - The objects arrive with exactly the floor's rights, never the sender's full access. A host child makes no
//!   section of its own (its arena is plain memory), so its section handles are the ones it was sent and kept (the
//!   hub set's; the page's and a region's close once mapped, so a `chain.load` adds none): each maps read and write
//!   only.
//!   The load's three events (seq, ack, the waiter) arrive synchronize-and-signal only.
//! - A `hello` with another number of objects than the page and its hub set exits 6 (a mismatched pair).
//! - A `chain.load` with another number of objects fails `pairMismatch`; one without `fanSlot` fails
//!   `fan_slot_missing` (mutation `--cfg mutant_fan_slot_optional` fails that one); a whole one loads; and no refusal
//!   leaves a handle behind (the child's handle count before and after).
//! - A chain loaded with three objects and no `fanSlot` waits on its region's own bell; with a `fanSlot` it is refused
//!   (mutation `mutant_own_bell_with_a_slot` fails that).
//! - A chain's thread runs in the system's audio class, by the system's own account; `--no-tc` leaves it at the normal
//!   priority (mutation `--cfg mutant_chain_role_unasked` fails it).
//! - The system gives that class to 32 threads of a process. The chains past it run above the priority of ordinary
//!   programs (mutation `mutant_refused_role_stays_normal`), and a parked chain gives its place back for one that is
//!   unparked (mutation `mutant_parked_chain_keeps_role`).
//! - The host application killed, the host dies with it (its job).
#![cfg(windows)]

use std::ffi::OsString;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use runecraft_ipc::channel::{ChanRx, ChanTx, RecvStatus, Transferable};
use runecraft_ipc::process::{Child, ChildExit, Spawn};
use summoner_proto::codec::{self, Direction, Frame, kind};
use summoner_proto::layout::Geometry;
use summoner_rt::region::{ChildPage, Region};
use windows_sys::Win32::Foundation::{
    CloseHandle, CompareObjectHandles, DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetProcessHandleCount, OpenProcess, PROCESS_DUP_HANDLE,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

const SR: f64 = 48_000.0;
/// The rights the floor pushes a read-write section with (`FILE_MAP_READ | FILE_MAP_WRITE`).
const SECTION_RW: u32 = 0x0004 | 0x0002;
/// The rights the floor pushes an event with (`SYNCHRONIZE | EVENT_MODIFY_STATE`).
const EVENT_RIGHTS: u32 = 0x0010_0000 | 0x0002;

fn bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_summoner-host"))
}

fn env() -> Vec<(OsString, OsString)> {
    std::env::vars_os().collect()
}

/// A process of ours opened for the probes below.
fn open_process(pid: u32, access: u32) -> OwnedHandle {
    // SAFETY: plain call; a null return is checked before the handle is owned.
    let h = unsafe { OpenProcess(access, 0, pid) };
    assert!(
        !h.is_null(),
        "OpenProcess({pid}): {}",
        std::io::Error::last_os_error()
    );
    // SAFETY: a live handle this process just opened, owned once.
    unsafe { OwnedHandle::from_raw_handle(h) }
}

/// The child's open handle count.
fn handle_count(pid: u32) -> u32 {
    let p = open_process(pid, PROCESS_QUERY_LIMITED_INFORMATION);
    let mut n = 0u32;
    // SAFETY: a live process handle and a live out-parameter.
    assert!(unsafe { GetProcessHandleCount(p.as_raw_handle(), &mut n) } != 0);
    n
}

/// The child's handle at `value`, duplicated into this process with the child's own access, if it has one there.
fn child_handle(child: &OwnedHandle, value: usize) -> Option<OwnedHandle> {
    let mut d: HANDLE = std::ptr::null_mut();
    // SAFETY: a live process handle with PROCESS_DUP_HANDLE; `value` may name nothing there (the call then fails);
    // `d` is a live out-parameter, owned at once on success.
    let ok = unsafe {
        DuplicateHandle(
            child.as_raw_handle(),
            value as HANDLE,
            GetCurrentProcess(),
            &mut d,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    };
    // SAFETY: a live handle just duplicated into this process, owned once.
    (ok != 0).then(|| unsafe { OwnedHandle::from_raw_handle(d) })
}

/// Whether two handles name one kernel object.
fn same_object(a: &OwnedHandle, b: &OwnedHandle) -> bool {
    // SAFETY: two live handles.
    unsafe { CompareObjectHandles(a.as_raw_handle(), b.as_raw_handle()) != 0 }
}

/// The access a handle was granted (`NtQueryObject`, `ObjectBasicInformation`).
fn granted_access(h: &OwnedHandle) -> u32 {
    use windows_sys::Wdk::Foundation::{NtQueryObject, ObjectBasicInformation};
    use windows_sys::Win32::System::WindowsProgramming::PUBLIC_OBJECT_BASIC_INFORMATION;
    let mut info = PUBLIC_OBJECT_BASIC_INFORMATION::default();
    let mut got = 0u32;
    // SAFETY: a live handle and a live, correctly sized out-buffer.
    let st = unsafe {
        NtQueryObject(
            h.as_raw_handle(),
            ObjectBasicInformation,
            (&mut info as *mut PUBLIC_OBJECT_BASIC_INFORMATION).cast(),
            std::mem::size_of::<PUBLIC_OBJECT_BASIC_INFORMATION>() as u32,
            &mut got,
        )
    };
    assert_eq!(st, 0, "NtQueryObject");
    info.GrantedAccess
}

/// A handle's object type name (`NtQueryObject`, `ObjectTypeInformation`): "Section", "Event", ...
fn type_name(h: &OwnedHandle) -> String {
    use windows_sys::Wdk::Foundation::{NtQueryObject, ObjectTypeInformation};
    use windows_sys::Win32::System::WindowsProgramming::PUBLIC_OBJECT_TYPE_INFORMATION;
    // The type information is the struct followed by its name's characters: room for both.
    let mut buf = vec![0u64; 128];
    let mut got = 0u32;
    // SAFETY: a live handle and a live, 8-aligned out-buffer of the size given.
    let st = unsafe {
        NtQueryObject(
            h.as_raw_handle(),
            ObjectTypeInformation,
            buf.as_mut_ptr().cast(),
            (buf.len() * 8) as u32,
            &mut got,
        )
    };
    assert_eq!(st, 0, "NtQueryObject(type)");
    // SAFETY: the call filled a PUBLIC_OBJECT_TYPE_INFORMATION at the buffer's start; its name points into the
    // buffer, `Length` bytes long.
    unsafe {
        let info = &*(buf.as_ptr() as *const PUBLIC_OBJECT_TYPE_INFORMATION);
        let name =
            std::slice::from_raw_parts(info.TypeName.Buffer, info.TypeName.Length as usize / 2);
        String::from_utf16_lossy(name)
    }
}

/// The access of every handle of the child whose object is of type `ty` (its handle values scanned; a child holds a
/// few hundred).
fn child_rights_of(child: &OwnedHandle, ty: &str) -> Vec<u32> {
    (1..0x4000usize)
        .map(|i| i * 4)
        .filter_map(|v| child_handle(child, v))
        .filter(|h| type_name(h) == ty)
        .map(|h| granted_access(&h))
        .collect()
}

/// Every handle of the child naming the same object as `ours` (its handle values scanned; a child holds a few
/// hundred), with the access each was granted.
fn child_copies(child: &OwnedHandle, ours: &OwnedHandle) -> Vec<u32> {
    (1..0x4000usize)
        .map(|i| i * 4)
        .filter_map(|v| child_handle(child, v))
        .filter(|h| same_object(h, ours))
        .map(|h| granted_access(&h))
        .collect()
}

/// A child spawned as the supervisor spawns it (its own job, kill-on-close; the pipe's name and its stderr pipe's as
/// its first arguments; nothing inherited), its channel bound.
struct Raw {
    child: Child,
    tx: ChanTx,
    rx: ChanRx,
    dec: codec::Decoder,
    pending: Vec<Frame>,
    page: Option<ChildPage>,
    takes_own_bell: bool,
}

impl Raw {
    fn spawn() -> Raw {
        Raw::spawn_with(&[], &[])
    }

    /// [`Raw::spawn`] with more arguments and environment.
    fn spawn_with(args: &[OsString], extra_env: &[(&str, &str)]) -> Raw {
        let (parent, end) = runecraft_ipc::channel::channel_pair().expect("a channel pair");
        let program = bin();
        let mut env = env();
        env.extend(
            extra_env
                .iter()
                .map(|(k, v)| (OsString::from(k), OsString::from(v))),
        );
        let child = runecraft_ipc::process::spawn_child(&Spawn::new(&program, args, &env), end)
            .expect("spawn");
        let (tx, rx) = parent
            .bind(&child)
            .expect("the child connects and is checked");
        Raw {
            child,
            tx,
            rx,
            dec: codec::Decoder::new(Direction::ToHost),
            pending: Vec::new(),
            page: None,
            takes_own_bell: false,
        }
    }

    fn send(&mut self, k: u16, id: u64, meta: &impl serde::Serialize, objs: &[&Transferable]) {
        let flags = if objs.is_empty() { 0 } else { codec::FF_FDS };
        let frame = codec::encode_msg(k, flags, id, meta, &[]);
        self.tx
            .send(&frame, objs, Instant::now() + Duration::from_secs(5))
            .expect("send");
    }

    /// The first frame matching `pred`, within `within`.
    fn frame(&mut self, mut pred: impl FnMut(&Frame) -> bool, within: Duration) -> Option<Frame> {
        let until = Instant::now() + within;
        loop {
            if let Some(i) = self.pending.iter().position(&mut pred) {
                return Some(self.pending.remove(i));
            }
            let mut buf = [0u8; 65536];
            let mut objs = Vec::new();
            match self.rx.recv(&mut buf, &mut objs, Some(until)) {
                Ok(RecvStatus::Data(n)) => {
                    let pending = &mut self.pending;
                    self.dec
                        .feed(&buf[..n], &mut |f| pending.push(f))
                        .expect("frames");
                }
                _ => return None,
            }
        }
    }

    /// `hello` with the page and the objects `extra` makes from it after it (its hub set's, a wrong set, ...).
    fn hello_with(&mut self, extra: impl FnOnce(&ChildPage) -> Vec<Transferable>) {
        let (page, pobj) = ChildPage::create().expect("the child page");
        let extra = extra(&page);
        let hello = codec::Hello::new("raw".into(), 1 + extra.len() as u32);
        let mut objs: Vec<&Transferable> = vec![&pobj];
        objs.extend(extra.iter());
        self.send(kind::HELLO, 1, &hello, &objs);
        self.page = Some(page);
    }

    /// A whole `hello` (the page and its hub set's object), answered.
    fn up() -> Raw {
        Raw::up_with(Raw::spawn())
    }

    /// [`Raw::up`] on a child already spawned.
    fn up_with(mut r: Raw) -> Raw {
        let (page, pobj) = ChildPage::create().expect("the child page");
        let bells = page.bell_transferables().expect("the hub set's object");
        let mut hello = codec::Hello::new("raw".into(), 1 + bells.len() as u32);
        hello.param_edit_receipts = true;
        let mut objs: Vec<&Transferable> = vec![&pobj];
        objs.extend(bells.iter());
        r.send(kind::HELLO, 1, &hello, &objs);
        r.page = Some(page);
        let f = r
            .frame(|f| f.header.id == 1, Duration::from_secs(10))
            .expect("hello's reply");
        r.takes_own_bell = f.meta_as::<codec::HelloReply>().unwrap().takes_own_bell();
        r
    }

    /// A `chain.load` of an empty chain on `key`: the region, then `objects` of [region's bells, waiter event] (all
    /// when None), `fanSlot` as given. Its `chain.loaded`.
    fn load(
        &mut self,
        id: u64,
        key: u64,
        objects: Option<usize>,
        fan_slot: Option<u8>,
    ) -> codec::ChainLoaded {
        // The region stays alive until the child answered.
        self.load_region(id, key, objects, fan_slot).0
    }

    /// [`Raw::load`], and the chain's region.
    fn load_region(
        &mut self,
        id: u64,
        key: u64,
        objects: Option<usize>,
        fan_slot: Option<u8>,
    ) -> (codec::ChainLoaded, Region) {
        let geo = Geometry {
            ch_in: 2,
            ..Geometry::stereo(64)
        };
        let (region, robj) = Region::create(geo, key, SR, 0).expect("a region");
        let mut rest = region.bell_transferables().expect("the region's doorbells");
        let page = self.page.as_ref().expect("hello first");
        rest.extend(
            page.hub_waiter_objects(fan_slot.unwrap_or(0))
                .expect("a waiter slot"),
        );
        rest.truncate(objects.unwrap_or(rest.len()));
        let mut m = codec::ChainLoad::default();
        m.chain_key = key;
        m.instance_id = region.instance_id();
        m.rate = SR;
        m.max_frames = geo.max_frames;
        m.ch_in = geo.ch_in;
        m.ch_out = geo.ch_out;
        m.max_midi = geo.max_midi;
        m.max_params = geo.max_params;
        m.tap_slot = geo.tap_slot;
        m.fds = 1 + rest.len() as u32;
        m.fan_slot = fan_slot;
        let mut objs: Vec<&Transferable> = vec![&robj];
        objs.extend(rest.iter());
        self.send(kind::CHAIN_LOAD, id, &m, &objs);
        let f = self
            .frame(
                |f| {
                    f.header.kind == kind::CHAIN_LOADED
                        && f.meta_as::<codec::ChainLoaded>()
                            .is_ok_and(|l| l.chain_key == key)
                },
                Duration::from_secs(10),
            )
            .expect("chain.loaded");
        (f.meta_as().unwrap(), region)
    }

    fn exit_within(&self, within: Duration) -> Option<ChildExit> {
        self.child
            .wait(Some(Instant::now() + within))
            .expect("wait")
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        self.child.kill();
    }
}

#[test]
fn outside_a_kill_on_close_job_the_host_refuses_with_exit_3() {
    // A pipe name as its first argument, so it gets as far as the check; no pipe exists (never reached).
    let mut cmd = std::process::Command::new(bin());
    cmd.arg(format!(
        r"\\.\pipe\summoner-host-nojob-{}",
        std::process::id()
    ))
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::piped());
    let (child, _job) =
        summoner_sys::job::spawn_in_a_job_without_kill_on_close(&mut cmd).expect("spawn");
    let out = child.wait_with_output().expect("wait");
    let err = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(3), "{err}");
    assert!(err.contains("not in a kill-on-close job"), "{err}");
}

#[test]
fn nothing_of_the_host_application_is_inherited() {
    // An inheritable event of ours, made before the spawn: a spawn that inherited handles would copy it.
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: 1,
    };
    // SAFETY: a live attributes struct; no name; the return is checked before it is owned.
    let ev = unsafe { CreateEventW(&sa, 1, 0, std::ptr::null()) };
    assert!(!ev.is_null());
    // SAFETY: a live handle this process just made, owned once.
    let ev = unsafe { OwnedHandle::from_raw_handle(ev) };
    let r = Raw::up();
    let child = open_process(r.child.pid(), PROCESS_DUP_HANDLE);
    // Not at its own value (where inheritance puts it), nor anywhere else.
    assert!(
        child_handle(&child, ev.as_raw_handle() as usize).is_none_or(|h| !same_object(&h, &ev)),
        "the child holds our inheritable event at its value"
    );
    assert!(
        child_copies(&child, &ev).is_empty(),
        "the child holds our inheritable event"
    );
}

#[test]
fn the_objects_arrive_with_exactly_the_floors_rights() {
    let mut r = Raw::up();
    let child = open_process(r.child.pid(), PROCESS_DUP_HANDLE);
    let sections = child_rights_of(&child, "Section");
    assert!(
        !sections.is_empty() && sections.iter().all(|a| *a == SECTION_RW),
        "after hello: the page's and the hub set's sections, read-write only: {sections:x?}"
    );
    let events_before = child_rights_of(&child, "Event")
        .iter()
        .filter(|a| **a == EVENT_RIGHTS)
        .count();
    let ok = r.load(2, 6, None, Some(0));
    assert!(ok.ok, "{ok:?}");
    let after = child_rights_of(&child, "Section");
    // The region's section is closed once it is mapped (`Region::open`): the load keeps no section handle.
    assert_eq!(
        after, sections,
        "after chain.load: no new section handle, all read-write only"
    );
    let events_after = child_rights_of(&child, "Event")
        .iter()
        .filter(|a| **a == EVENT_RIGHTS)
        .count();
    assert_eq!(
        events_after,
        events_before + 3,
        "chain.load's seq, ack and waiter events, synchronize-and-signal only"
    );
}

/// The objects a test `hello` carries after the page, made from the page.
type Extra = fn(&ChildPage) -> Vec<Transferable>;

#[test]
fn a_hello_with_another_number_of_objects_exits_6() {
    // The page alone (its hub set missing), and the page with its hub set and one object more: only the count
    // refuses the second (the floor takes the hub set and would leave the spare), so mutation
    // `mutant_hello_extra_fd_accepted` turns this red.
    let cases: [(&str, Extra); 2] = [
        ("page alone", |_| Vec::new()),
        ("one too many", |page| {
            let mut v = page.bell_transferables().expect("the hub set's object");
            v.push(ChildPage::create().expect("a spare section").1);
            v
        }),
    ];
    for (name, extra) in cases {
        let mut r = Raw::spawn();
        r.hello_with(extra);
        assert_eq!(
            r.exit_within(Duration::from_secs(10)),
            Some(ChildExit::Exited(6)),
            "{name}"
        );
    }
}

/// The `chain.load` reasons of the refused loads in the diagnostic log in `dir` (the wire's `chain.loaded` carries
/// none), once `want` of them are there or 5 s passed. On Windows the log's current file is named by `current.txt`.
fn refusal_reasons(dir: &std::path::Path, want: usize) -> Vec<String> {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let text = std::fs::read_to_string(dir.join("current.txt"))
            .ok()
            .and_then(|c| std::fs::read_to_string(dir.join(c)).ok())
            .unwrap_or_default();
        let r: Vec<String> = text
            .lines()
            .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
            .filter(|v| v["msg"] == "chain.load" && v["fields"]["ok"] == false)
            .filter_map(|v| v["fields"]["reason"].as_str().map(str::to_string))
            .collect();
        if r.len() >= want || Instant::now() > until {
            return r;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn chain_load_refusals_fail_the_load_and_leave_no_handle_behind() {
    let dir = std::env::temp_dir().join(format!("summoner-host-pm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The log folder as the child's check takes it (no verbatim prefix).
    let dir = PathBuf::from(
        dir.canonicalize()
            .unwrap()
            .to_str()
            .unwrap()
            .trim_start_matches(r"\\?\"),
    );
    let mut r = Raw::up_with(Raw::spawn_with(
        &["--log-dir".into(), dir.clone().into()],
        &[
            ("SUMMONER_LOG", "host=info"),
            ("SUMMONER_LOG_SALT", "00112233445566778899aabbccddeeff"),
        ],
    ));
    let pid = r.child.pid();
    // A whole load first, so the child's own lazily made handles (threads, the arena) exist before the counts.
    let ok = r.load(10, 1, None, Some(0));
    assert!(ok.ok, "a whole chain.load loads: {ok:?}");
    let before = handle_count(pid);
    // The region alone (a Windows load carries four objects), then all four without a `fanSlot`.
    let short = r.load(11, 2, Some(1), Some(1));
    assert_eq!(
        (short.chain_key, short.ok),
        (2, false),
        "the short load fails"
    );
    let bare = r.load(12, 3, None, None);
    assert_eq!(
        (bare.chain_key, bare.ok),
        (3, false),
        "the load without fanSlot fails"
    );
    // An own bell's three objects, with a slot named all the same.
    let both = r.load(14, 5, Some(2), Some(3));
    assert_eq!((both.chain_key, both.ok), (5, false), "one or the other");
    // Every refused object closed: the count is back where it was (a short settle for the reader's drops).
    let until = Instant::now() + Duration::from_secs(2);
    let mut after = handle_count(pid);
    while after != before && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
        after = handle_count(pid);
    }
    assert_eq!(
        after,
        before,
        "the refusals left {} handle(s)",
        after as i64 - before as i64
    );
    // The child and its next load go on.
    assert!(r.load(13, 4, None, Some(2)).ok, "the next whole load loads");
    let reasons = refusal_reasons(&dir, 3);
    assert_eq!(reasons.len(), 3, "{reasons:?}");
    assert!(
        reasons[0].starts_with(
            "pairMismatch: chain.load carries 2 descriptors; a Windows chain.load carries 4"
        ),
        "{reasons:?}"
    );
    assert!(reasons[1].starts_with("fan_slot_missing"), "{reasons:?}");
    assert!(
        reasons[2].starts_with("pairMismatch: chain.load carries 3 descriptors"),
        "{reasons:?}"
    );
    drop(r);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A chain loaded without a waiter slot runs at its region's own bell: each block answered long before its thread would
/// look by itself (every 250 ms), while a chain beside it waits on the hub as ever.
#[test]
fn a_chain_without_a_waiter_slot_runs_at_its_own_bell() {
    use std::sync::Arc;
    use std::sync::atomic::Ordering::Acquire;
    use summoner_rt::rt::{AudioCounters, ChainLink, ChainState, Tempo, Visit, ring_group_with};
    let mut r = Raw::up();
    assert!(r.takes_own_bell, "the host says so in its hello");
    let (hub, on_hub) = r.load_region(10, 1, None, Some(0));
    let (own, on_own) = r.load_region(11, 2, Some(2), None);
    assert!(hub.ok && own.ok, "{hub:?} {own:?}");
    for (id, key) in [(12, 1), (13, 2)] {
        r.send(
            kind::CHAIN_PREPARE,
            id,
            &codec::ChainRef::new(key, true),
            &[],
        );
        r.frame(
            |f| f.header.kind == kind::CHAIN_PREPARED,
            Duration::from_secs(10),
        )
        .expect("chain.prepared");
    }
    let page = Arc::new(r.page.take().unwrap());
    let link = |region: Region, own_bell| {
        let mut l = ChainLink::new(
            Arc::new(region),
            page.clone(),
            0,
            1,
            false,
            0,
            Arc::from([]),
        );
        l.own_bell = own_bell;
        Arc::new(l)
    };
    let links = [link(on_hub, false), link(on_own, true)];
    let counters = AudioCounters::default();
    let mut states = links
        .each_ref()
        .map(|l| ChainState::new(l.region.instance_id(), 1, 0, 64, 144));
    let mut slow = 0;
    for block in 1..=40u64 {
        for (l, st) in links.iter().zip(&mut states) {
            let v = Visit {
                block,
                offset: 0,
                len: 64,
                total: 64,
                pos: block * 64,
                block_pos: block * 64,
                loop_frames: 0,
                loop_start: 0,
                sample_rate: SR,
                tempo: Tempo::default(),
                playing: true,
                release: false,
            };
            let (mut a, mut b) = ([0.5f32; 64], [0.5f32; 64]);
            assert!(st.visit(l, &v, [&mut a, &mut b], &[], &[], &counters));
        }
        ring_group_with(&page, 0, block, &links[1..], &counters);
        let from = Instant::now();
        while links
            .iter()
            .any(|l| l.region.ack().load(Acquire) < l.region.seq().load(Acquire))
        {
            assert!(
                from.elapsed() < Duration::from_secs(2),
                "block {block} is not answered"
            );
            std::thread::sleep(Duration::from_micros(200));
        }
        slow += u32::from(from.elapsed() > Duration::from_millis(40));
    }
    assert!(slow < 5, "{slow} of 40 blocks were answered late");
}

/// The base priorities of the process's threads, highest first, as the system lists them.
fn thread_priorities(pid: u32) -> Vec<i32> {
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    // SAFETY: a snapshot of the system's threads; the handle is owned below.
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    assert!(!snap.is_null() && snap as isize != -1);
    // SAFETY: a live handle nobody else owns.
    let snap = unsafe { OwnedHandle::from_raw_handle(snap) };
    // SAFETY: plain integers, for which zero is a value.
    let mut e: THREADENTRY32 = unsafe { std::mem::zeroed() };
    e.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
    let mut out = Vec::new();
    // SAFETY: a live snapshot and an entry of the size it names.
    let mut more = unsafe { Thread32First(snap.as_raw_handle(), &mut e) } != 0;
    while more {
        if e.th32OwnerProcessID == pid {
            out.push(e.tpBasePri);
        }
        // SAFETY: as above.
        more = unsafe { Thread32Next(snap.as_raw_handle(), &mut e) } != 0;
    }
    out.sort_unstable_by(|a, b| b.cmp(a));
    out
}

/// The system's realtime range starts here; every ordinary thread is below it.
const REALTIME_FROM: i32 = 16;

#[test]
fn a_chains_thread_runs_in_the_systems_audio_class() {
    for (args, wanted) in [(vec![], 2), (vec!["--no-tc".into()], 0)] {
        let mut r = Raw::up_with(Raw::spawn_with(&args, &[]));
        let pid = r.child.pid();
        assert!(
            thread_priorities(pid).iter().all(|p| *p < REALTIME_FROM),
            "no chain yet: {:?}",
            thread_priorities(pid)
        );
        assert!(r.load(10, 1, None, Some(0)).ok);
        assert!(r.load(11, 2, None, Some(1)).ok);
        let audio = |v: &[i32]| v.iter().filter(|p| **p >= REALTIME_FROM).count();
        let until = Instant::now() + Duration::from_secs(5);
        let mut now = thread_priorities(pid);
        while audio(&now) != wanted && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
            now = thread_priorities(pid);
        }
        assert_eq!(audio(&now), wanted, "{args:?}: {now:?}");
    }
}

/// Waits until the host's threads are as `good` says.
fn until_priorities(pid: u32, what: &str, good: impl Fn(&[i32]) -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let now = thread_priorities(pid);
        if good(&now) {
            return;
        }
        assert!(Instant::now() < until, "{what}: {now:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn chains_past_the_systems_audio_class_stay_above_ordinary_programs() {
    // An ordinary thread's base priority: 8 as a rule, 6 where the tests run in a process of a lower class. The host
    // takes its class from this process, whose own threads are all ordinary.
    let ordinary = thread_priorities(std::process::id())
        .last()
        .copied()
        .expect("this process has a thread");
    let mut r = Raw::up();
    let pid = r.child.pid();
    let raised = |v: &[i32]| v.iter().filter(|p| **p > ordinary).count();
    let audio = |v: &[i32]| v.iter().filter(|p| **p >= REALTIME_FROM).count();
    let before = raised(&thread_priorities(pid));
    const CHAINS: u8 = 36;
    for n in 0..CHAINS {
        assert!(
            r.load(10 + u64::from(n), u64::from(n) + 1, None, Some(n))
                .ok
        );
    }
    until_priorities(pid, "every chain is raised", |v| {
        raised(v) == before + usize::from(CHAINS)
    });
    let given = audio(&thread_priorities(pid));
    assert!(
        given < usize::from(CHAINS),
        "the system's limit is not reached: {given}"
    );

    // The chains that have the class are parked, all but two; then a chain that was refused is parked and unparked.
    let route = |r: &mut Raw, k: u16, key: u64| {
        let m = codec::ChainUnpark::new(key, 0);
        r.send(k, 100 + key, &m, &[]);
    };
    for key in 3..=given as u64 {
        route(&mut r, kind::CHAIN_PARK, key);
    }
    until_priorities(pid, "parked chains give the class back", |v| audio(v) == 2);
    let last = u64::from(CHAINS);
    route(&mut r, kind::CHAIN_PARK, last);
    until_priorities(pid, "the refused one is parked", |v| {
        raised(v) == before + 2 + usize::from(CHAINS) - given - 1
    });
    route(&mut r, kind::CHAIN_UNPARK, last);
    until_priorities(pid, "the unparked chain has the class", |v| audio(v) == 3);
}

/// The host application as a process of its own (this test binary re-run): it spawns a host, prints its pid, and
/// waits to be killed.
const HELPER: &str = "SUMMONER_TEST_PROCESS_MODEL_HELPER";

#[test]
fn the_host_dies_with_the_host_application() {
    if std::env::var_os(HELPER).is_some() {
        let r = Raw::up();
        println!("host-pid {}", r.child.pid());
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let mut helper = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "the_host_dies_with_the_host_application",
            "--nocapture",
            "--test-threads",
            "1",
        ])
        .env(HELPER, "1")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("the helper");
    let mut out = std::io::BufReader::new(helper.stdout.take().unwrap());
    let pid = loop {
        let mut line = String::new();
        let n = std::io::BufRead::read_line(&mut out, &mut line).unwrap();
        assert!(n > 0, "the helper ended before naming its host");
        // libtest may print the test's name on the same line first.
        if let Some((_, p)) = line.trim().split_once("host-pid ") {
            break p.parse::<u32>().unwrap();
        }
    };
    let host = open_process(pid, PROCESS_SYNCHRONIZE);
    helper.kill().unwrap();
    helper.wait().unwrap();
    // SAFETY: a live process handle opened with SYNCHRONIZE.
    let w = unsafe { WaitForSingleObject(host.as_raw_handle(), 10_000) };
    assert_eq!(w, 0, "the host outlived the host application");
    // (No CloseHandle by hand: `host` closes on drop.)
    let _ = CloseHandle;
}
