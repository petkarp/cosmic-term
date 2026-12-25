//! Transport only. Bytes from the PTY go straight to libghostty-vt.
use crate::terminal::Event;
use crate::{ghostty::Screen, terminal::EventProxy};
use parking_lot::FairMutex;
use rustix::{
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    termios::{Winsize, tcsetwinsize},
};
use std::{
    fs::File,
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{Child, Command},
};

#[derive(Clone, Debug)]
pub struct Shell {
    program: String,
    args: Vec<String>,
}
impl Shell {
    pub fn new(program: String, args: Vec<String>) -> Self {
        Self { program, args }
    }
}

#[derive(Clone, Default, Debug)]
pub struct Options {
    pub shell: Option<Shell>,
    pub working_directory: Option<PathBuf>,
    pub drain_on_exit: bool,
}

#[derive(Clone, Copy)]
pub struct WindowSize {
    pub num_cols: u16,
    pub num_lines: u16,
    pub cell_width: u16,
    pub cell_height: u16,
}
impl WindowSize {
    fn winsize(self) -> Winsize {
        Winsize {
            ws_row: self.num_lines,
            ws_col: self.num_cols,
            ws_xpixel: self.num_cols.saturating_mul(self.cell_width),
            ws_ypixel: self.num_lines.saturating_mul(self.cell_height),
        }
    }
}

pub struct Pty {
    master: File,
    pub child: Child,
}

pub fn open(options: &Options, size: WindowSize) -> io::Result<Pty> {
    let pair = rustix_openpty::openpty(None, Some(&size.winsize()))?;
    let master = File::from(pair.controller);
    fcntl_setfl(&master, fcntl_getfl(&master)? | OFlags::NONBLOCK)?;
    let mut cmd = if let Some(shell) = &options.shell {
        let mut cmd = Command::new(&shell.program);
        cmd.args(&shell.args);
        cmd
    } else {
        Command::new(
            std::env::var_os("SHELL")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/bin/sh".into()),
        )
    };
    if let Some(path) = &options.working_directory {
        cmd.current_dir(path);
    }
    cmd.env("TERM", "xterm-256color")
        .env("COLORTERM", "truecolor")
        .stdin(pair.user.try_clone()?)
        .stdout(pair.user.try_clone()?)
        .stderr(pair.user);
    // Only async-signal-safe syscalls between fork and exec. Standard input
    // already refers to the slave by the time pre_exec runs.
    unsafe {
        cmd.pre_exec(|| {
            rustix::process::setsid()?;
            rustix::process::ioctl_tiocsctty(rustix::stdio::stdin())?;
            Ok(())
        });
    }
    Ok(Pty {
        master,
        child: cmd.spawn()?,
    })
}

use polling::{Events, PollMode, Poller};
use std::{
    borrow::Cow,
    collections::VecDeque,
    io::{self, Read, Write},
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

enum Request {
    Write(Cow<'static, [u8]>),
    Resize(WindowSize),
    Shutdown,
}

pub struct Notifier {
    tx: mpsc::Sender<Request>,
    poll: Arc<Poller>,
}
impl Notifier {
    fn send(&self, msg: Request) {
        if self.tx.send(msg).is_ok() {
            let _ = self.poll.notify();
        }
    }
    pub fn notify(&self, bytes: impl Into<Cow<'static, [u8]>>) {
        let data = bytes.into();
        if !data.is_empty() {
            self.send(Request::Write(data));
        }
    }
    pub fn on_resize(&self, size: WindowSize) {
        self.send(Request::Resize(size));
    }
}
impl Drop for Notifier {
    fn drop(&mut self) {
        self.send(Request::Shutdown);
    }
}

pub fn spawn(
    pty: Pty,
    screen: Arc<FairMutex<Screen>>,
    events: EventProxy,
    drain: bool,
) -> io::Result<Notifier> {
    let (tx, rx) = mpsc::channel();
    let poll = Arc::new(Poller::new()?);
    let notifier = Notifier {
        tx,
        poll: poll.clone(),
    };
    std::thread::Builder::new()
        .name("Ghostty PTY".into())
        .spawn(move || {
            let mut pty = pty;
            #[cfg(target_os = "linux")]
            let pidfd = rustix::process::Pid::from_raw(pty.child.id() as i32).and_then(|pid| {
                rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()).ok()
            });
            #[cfg(not(target_os = "linux"))]
            let pidfd: Option<std::os::fd::OwnedFd> = None;
            // Keep both descriptors alive through deregistration.
            let watching = pidfd
                .as_ref()
                .is_some_and(|fd| unsafe { poll.add(fd, polling::Event::readable(1)).is_ok() });
            if let Err(e) = run(&mut pty, &screen, &events, drain, &poll, rx, watching) {
                log::error!("PTY failed: {e}");
            }
            let _ = poll.delete(&pty.master);
            if let Some(fd) = pidfd {
                let _ = poll.delete(fd);
            }
            drop(pty.master);
            events.send_event(Event::Exit);
            let _ = pty.child.wait();
        })?;
    Ok(notifier)
}

fn run(
    pty: &mut Pty,
    screen: &FairMutex<Screen>,
    events: &EventProxy,
    drain: bool,
    poll: &Arc<Poller>,
    rx: mpsc::Receiver<Request>,
    watching: bool,
) -> io::Result<()> {
    let mut interest = polling::Event::readable(0);
    // The owner deregisters before dropping the PTY on every exit path.
    unsafe { poll.add_with_mode(&pty.master, interest, PollMode::Level)? };
    let mut ready = Events::new();
    let mut queue = VecDeque::new();
    let mut written = 0;
    let mut buffer = vec![0u8; 65536];
    let mut previous = Vec::new();
    let mut deadline: Option<Instant> = None;
    loop {
        ready.clear();
        let timeout = deadline.map(|t| t.saturating_duration_since(Instant::now()));
        let timeout = if watching {
            timeout
        } else {
            Some(
                timeout
                    .unwrap_or(Duration::MAX)
                    .min(Duration::from_millis(250)),
            )
        };
        match poll.wait(&mut ready, timeout) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            result => {
                result?;
            }
        }
        for request in rx.try_iter() {
            match request {
                Request::Shutdown => return Ok(()),
                Request::Resize(size) => tcsetwinsize(&pty.master, size.winsize())?,
                Request::Write(data) => queue.push_back(data),
            }
        }
        let exited = if watching {
            ready.iter().any(|e| e.key == 1)
        } else {
            pty.child.try_wait()?.is_some()
        };
        if ready.iter().any(|e| e.key == 0 && e.readable) || (exited && drain) {
            let mut total = 0;
            let mut repeated = false;
            loop {
                match pty.master.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        // Only preflight a repeated, single small read. Never
                        // skip parsing, including queries and mode changes.
                        repeated = total == 0 && n <= 4096 && previous == buffer[..n];
                        if !repeated {
                            previous.clear();
                            if total == 0 && n <= 4096 {
                                previous.extend_from_slice(&buffer[..n]);
                            }
                        }
                        screen.lock().write(&buffer[..n]);
                        total += n;
                        if total >= buffer.len() && !(exited && drain) {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e)
                        if e.kind() == io::ErrorKind::WouldBlock
                            || e.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) =>
                    {
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
            if total > 0 {
                let mut term = screen.lock();
                if term.synchronized() {
                    deadline.get_or_insert_with(|| Instant::now() + Duration::from_millis(150));
                } else {
                    if deadline.take().is_some() || !repeated || !term.unchanged_text_frame() {
                        events.send_event(Event::Wakeup);
                    }
                }
            }
        }
        if deadline.is_some_and(|t| t <= Instant::now()) {
            deadline = None;
            events.send_event(Event::Wakeup);
        }
        if exited {
            return Ok(());
        }
        while let Some(data) = queue.front() {
            match pty.master.write(&data[written..]) {
                Ok(0) => break,
                Ok(n) => {
                    written += n;
                    if written == data.len() {
                        queue.pop_front();
                        written = 0;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        if interest.writable == queue.is_empty() {
            interest.writable = !queue.is_empty();
            poll.modify_with_mode(&pty.master, interest, PollMode::Level)?;
        }
    }
}
