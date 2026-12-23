//! The host program spawned by hand, and this end of its channel: what the tests that speak the protocol themselves
//! share. On unix a socketpair whose other end is the child's descriptor 3; on Windows the floor's named pipe, its name
//! the child's first argument, and the child in its kill-on-close job.

use super::child_bin;
use runecraft_ipc::channel::Transferable;
use runecraft_ipc::process::ChildExit;
use std::ffi::OsString;
use std::path::Path;
use std::time::Duration;
#[cfg(windows)]
use std::time::Instant;

/// The child process and this end of its channel.
#[cfg(unix)]
pub struct Link {
    pub pid: u32,
    pub sock: std::os::unix::net::UnixStream,
}

#[cfg(unix)]
impl Link {
    /// The child of `args` with exactly the environment `env` (Windows takes `temp`; here it is unused).
    pub fn spawn(args: &[OsString], env: Vec<(OsString, OsString)>, _temp: &Path) -> Link {
        use std::os::fd::AsFd;
        let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
        let pid = runecraft_ipc::process::unix::spawn_stdio_only(
            &child_bin(),
            args,
            &env,
            theirs.as_fd(),
            None,
        )
        .expect("spawn");
        drop(theirs);
        ours.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        Link { pid, sock: ours }
    }

    /// `frame` with `objs` (its first byte carries the descriptor, as the supervisor sends one).
    pub fn send(&mut self, frame: &[u8], objs: &[&Transferable]) {
        use std::io::Write;
        use std::os::fd::AsFd;
        let sent = match objs {
            [] => 0,
            [one] => runecraft_ipc::uds::send_with_fd(&self.sock, frame, one.as_fd()).unwrap(),
            more => panic!("{} descriptors on one frame", more.len()),
        };
        self.sock.write_all(&frame[sent..]).unwrap();
    }

    /// The bytes that came within a short wait: `Some(0)` when the child's end is closed, `None` when nothing came.
    pub fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        std::io::Read::read(&mut self.sock, buf).ok()
    }

    /// Our end closed: the child reads the end of the stream.
    pub fn close(&mut self) {
        self.sock.shutdown(std::net::Shutdown::Both).unwrap();
    }

    /// Our end of the writing closed, the reading still open.
    pub fn finish(&mut self) {
        self.sock.shutdown(std::net::Shutdown::Write).unwrap();
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn exit(&self) -> ChildExit {
        runecraft_ipc::process::unix::wait_child(self.pid).expect("reap our child")
    }

    /// Ends our own child, by its recorded pid; harmless if it is gone already.
    pub fn kill(&self) {
        super::sigkill(self.pid);
        let _ = runecraft_ipc::process::unix::wait_child(self.pid);
    }
}

/// The child process and this end of its channel.
#[cfg(windows)]
pub struct Link {
    child: runecraft_ipc::process::Child,
    /// `None` once closed.
    ends: Option<(
        runecraft_ipc::channel::ChanTx,
        runecraft_ipc::channel::ChanRx,
    )>,
}

#[cfg(windows)]
impl Link {
    /// The child of `args` with `env` over the system's own variables (a Windows process needs some of them to load its
    /// libraries), its temporary folder at `temp`: a host given no `--crash-log` puts its crash log there.
    pub fn spawn(args: &[OsString], env: Vec<(OsString, OsString)>, temp: &Path) -> Link {
        let (parent, end) = runecraft_ipc::channel::channel_pair().expect("a channel pair");
        let mut all: Vec<(OsString, OsString)> = std::env::vars_os().collect();
        let temp = ["TMP", "TEMP"].map(|k| (OsString::from(k), OsString::from(temp)));
        for (name, value) in temp.into_iter().chain(env) {
            all.retain(|(k, _)| !k.eq_ignore_ascii_case(&name));
            all.push((name, value));
        }
        let child = runecraft_ipc::process::spawn_child(
            &runecraft_ipc::process::Spawn::new(&child_bin(), args, &all),
            end,
        )
        .expect("spawn");
        let ends = parent.bind(&child).expect("the child connects");
        Link {
            child,
            ends: Some(ends),
        }
    }

    pub fn send(&mut self, frame: &[u8], objs: &[&Transferable]) {
        let (tx, _) = self.ends.as_mut().expect("an open channel");
        tx.send(frame, objs, Instant::now() + Duration::from_secs(10))
            .unwrap();
    }

    /// The bytes that came within a short wait: `Some(0)` when the child's end is closed, `None` when nothing came.
    pub fn recv(&mut self, buf: &mut [u8]) -> Option<usize> {
        use runecraft_ipc::channel::RecvStatus;
        let Some((_, rx)) = self.ends.as_mut() else {
            return Some(0);
        };
        let until = Instant::now() + Duration::from_millis(200);
        match rx.recv(buf, &mut Vec::new(), Some(until)) {
            Ok(RecvStatus::Data(n)) => Some(n),
            Ok(RecvStatus::TimedOut) => None,
            _ => Some(0),
        }
    }

    /// Our end closed: the child reads the end of the stream.
    pub fn close(&mut self) {
        self.ends = None;
    }

    /// A pipe has no end of the writing alone: the whole channel closes.
    pub fn finish(&mut self) {
        self.close();
    }

    pub fn pid(&self) -> u32 {
        self.child.pid()
    }

    pub fn exit(&self) -> ChildExit {
        self.child
            .wait(Some(Instant::now() + Duration::from_secs(10)))
            .expect("wait")
            .expect("the child ends within 10 s")
    }

    pub fn kill(&self) {
        self.child.kill();
    }
}
