//! Sealed boxes made with Linux namespaces, without root.
//!
//! The app starts a box by running its own program again as
//! `workshop __box`, with a [`BoxSpec`] in the environment. That helper:
//!
//! 1. lowers its priority (nice 19, idle disk class) and keeps to the chosen
//!    processor threads;
//! 2. makes new user, mount, PID, network, IPC and UTS namespaces. Inside,
//!    it is user 1000 (the app's own user outside) with no capabilities after
//!    the final `exec`. Only then does it make itself non-dumpable (before,
//!    its /proc/self files would belong to root and the maps couldn't be written);
//! 3. forks the box's PID 1, which builds a fresh root: a read-only view of
//!    `/usr` and a few `/etc` files, the project at `/work`, Claude's home at
//!    `/home/box`, private `/tmp` and `/dev`. Website folders, `DATA_DIR`,
//!    AutoNode and everything else on the server simply aren't there;
//! 4. has no network but loopback. On `127.0.0.1:3128` it relays to the app's
//!    filtering proxy through a Unix socket mounted at `/run/workshop/proxy.sock`.
//!    The proxy only lets connections through to the internet;
//! 5. runs the command with `no_new_privs`, waits for it, and exits with its code.
//!
//! If the app dies, the box dies with it (`PR_SET_PDEATHSIG`).

use serde::{Deserialize, Serialize};
use std::ffi::CString;
use std::io::{Read, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

pub const SPEC_VAR: &str = "WORKSHOP_BOX_SPEC";
/// Printed on stderr when /proc had to be shared (see docs/SECURITY.md).
pub const SHARED_PROC_MARK: &str = "workshop-box: shared /proc";
pub const PROXY_PORT: u16 = 3128;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct BoxSpec {
    /// Mounted read-write at /work.
    pub work: PathBuf,
    /// Mounted read-write at /home/box.
    pub home: PathBuf,
    /// Mounted read-only at the same path (Claude Code, Node.js outside /usr).
    pub read_only: Vec<PathBuf>,
    /// The app's proxy socket for this box, mounted at /run/workshop/proxy.sock.
    pub proxy_socket: PathBuf,
    /// Processor threads the box may use (empty: all).
    pub cpus: Vec<usize>,
    pub tmp_mb: u32,
    /// Share the server's /proc even if a fresh one is allowed. Only the
    /// tests set it, to check the Landlock path most servers end up on.
    #[serde(default)]
    pub share_proc: bool,
    /// The complete environment of the command.
    pub env: Vec<(String, String)>,
    pub argv: Vec<String>,
}

fn fail(what: &str, err: std::io::Error) -> ! {
    let _ = writeln!(std::io::stderr(), "workshop-box: {what}: {err}");
    std::process::exit(125)
}

fn check(what: &str, r: libc::c_int) {
    if r < 0 {
        fail(what, std::io::Error::last_os_error());
    }
}

fn cstr(p: &Path) -> CString {
    CString::new(p.as_os_str().as_encoded_bytes())
        .unwrap_or_else(|_| fail("path", std::io::ErrorKind::InvalidInput.into()))
}

fn mount(
    src: Option<&Path>,
    dst: &Path,
    fstype: Option<&str>,
    flags: libc::c_ulong,
    data: Option<&str>,
) -> std::io::Result<()> {
    let src = src.map(cstr);
    let dst = cstr(dst);
    let fstype = fstype.map(|f| CString::new(f).unwrap());
    let data = data.map(|d| CString::new(d).unwrap());
    // SAFETY: every pointer is a valid NUL-terminated string or null, alive for the call.
    let r = unsafe {
        libc::mount(
            src.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            dst.as_ptr(),
            fstype.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            flags,
            data.as_ref().map_or(std::ptr::null(), |s| s.as_ptr() as *const libc::c_void),
        )
    };
    if r < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}

/// Flags a bind remount must keep: in a user namespace, a mount's
/// nosuid/nodev/noexec/atime flags are locked and can't be cleared.
fn locked_flags(path: &Path) -> libc::c_ulong {
    let p = cstr(path);
    // SAFETY: statvfs fills the zeroed struct; the path is a valid C string.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(p.as_ptr(), &mut st) } < 0 {
        return libc::MS_NOSUID | libc::MS_NODEV;
    }
    let f = st.f_flag;
    let mut out = 0;
    for (st_flag, ms_flag) in [
        (libc::ST_NOSUID, libc::MS_NOSUID),
        (libc::ST_NODEV, libc::MS_NODEV),
        (libc::ST_NOEXEC, libc::MS_NOEXEC),
        (libc::ST_NOATIME, libc::MS_NOATIME),
        (libc::ST_NODIRATIME, libc::MS_NODIRATIME),
        (libc::ST_RELATIME, libc::MS_RELATIME),
    ] {
        if f & st_flag != 0 {
            out |= ms_flag;
        }
    }
    out
}

/// Make the mount point (a folder or an empty file, like the source) and bind.
fn bind(src: &Path, dst: &Path, read_only: bool) -> std::io::Result<()> {
    let meta = std::fs::metadata(src)?;
    if meta.is_dir() {
        std::fs::create_dir_all(dst)?;
    } else {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dst)?;
    }
    mount(Some(src), dst, None, libc::MS_BIND | libc::MS_REC, None)?;
    let flags = libc::MS_BIND | libc::MS_REMOUNT | libc::MS_NOSUID | locked_flags(dst);
    let flags = if read_only { flags | libc::MS_RDONLY } else { flags };
    mount(None, dst, None, flags, None)
}

fn write_file(path: &Path, body: &str) {
    if let Err(e) = std::fs::write(path, body) {
        fail(&format!("writing {}", path.display()), e);
    }
}

/// Entry point of `workshop __box`. Never returns.
pub fn run_helper() -> ! {
    let spec: BoxSpec = match std::env::var(SPEC_VAR).ok().and_then(|s| serde_json::from_str(&s).ok()) {
        Some(s) => s,
        None => fail("spec", std::io::ErrorKind::InvalidInput.into()),
    };
    if spec.argv.is_empty() {
        fail("spec", std::io::ErrorKind::InvalidInput.into());
    }

    // SAFETY: plain syscalls on this process with constant arguments.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0);
        libc::setpriority(libc::PRIO_PROCESS, 0, 19);
        // ioprio_set(IOPRIO_WHO_PROCESS, self, IOPRIO_CLASS_IDLE): disk time only when nobody else wants it.
        libc::syscall(libc::SYS_ioprio_set, 1, 0, 3 << 13);
    }
    if !spec.cpus.is_empty() {
        // SAFETY: cpu_set_t is a plain bit set; CPU_SET stays within its size.
        unsafe {
            let mut set: libc::cpu_set_t = std::mem::zeroed();
            for &c in &spec.cpus {
                if c < libc::CPU_SETSIZE as usize {
                    libc::CPU_SET(c, &mut set);
                }
            }
            libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set);
        }
    }

    // SAFETY: getuid/getgid can't fail.
    let (uid, gid) = unsafe { (libc::getuid(), libc::getgid()) };
    let flags = libc::CLONE_NEWUSER
        | libc::CLONE_NEWNS
        | libc::CLONE_NEWPID
        | libc::CLONE_NEWNET
        | libc::CLONE_NEWIPC
        | libc::CLONE_NEWUTS;
    // SAFETY: unshare on the current single-threaded process.
    if unsafe { libc::unshare(flags) } < 0 {
        let e = std::io::Error::last_os_error();
        let _ = writeln!(
            std::io::stderr(),
            "workshop-box: namespaces: {e}. This server doesn't let websites create sealed boxes \
             (user namespaces are turned off)."
        );
        std::process::exit(126);
    }
    write_file(Path::new("/proc/self/setgroups"), "deny");
    write_file(Path::new("/proc/self/uid_map"), &format!("1000 {uid} 1"));
    write_file(Path::new("/proc/self/gid_map"), &format!("1000 {gid} 1"));
    // Only now: a non-dumpable process's /proc/self files belong to root,
    // so the maps above couldn't be written.
    // SAFETY: prctl on our own process with constant arguments.
    unsafe {
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }

    // A pipe tells the box whether the outer helper is still alive: in the
    // new PID namespace the box can't see its parent's process id.
    let mut alive = [0 as libc::c_int; 2];
    // SAFETY: pipe2 fills the two-element array.
    check("pipe", unsafe { libc::pipe2(alive.as_mut_ptr(), libc::O_CLOEXEC) });
    // SAFETY: fork in a single-threaded process.
    let outer = unsafe { libc::getpid() };
    let pid = unsafe { libc::fork() };
    if pid < 0 {
        fail("fork", std::io::Error::last_os_error());
    }
    if pid > 0 {
        // The outer helper: wait for the box and pass on how it ended.
        // SAFETY: closing our copy of the read end.
        unsafe { libc::close(alive[0]) };
        let mut status = 0;
        // SAFETY: waiting for our own child.
        while unsafe { libc::waitpid(pid, &mut status, 0) } < 0 {
            if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
                std::process::exit(125);
            }
        }
        // The empty mount point the box's root was built on.
        let _ = std::fs::remove_dir(format!("/tmp/.workshop-root-{outer}"));
        if libc::WIFEXITED(status) {
            std::process::exit(libc::WEXITSTATUS(status));
        }
        std::process::exit(128 + libc::WTERMSIG(status));
    }

    // The box's PID 1. Die with the outer helper; if it already died before
    // that was set up, its end of the pipe is closed and we stop here.
    // SAFETY: constant arguments; poll on our own pipe with no wait.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0);
        libc::close(alive[1]);
        let mut pfd = libc::pollfd { fd: alive[0], events: libc::POLLIN, revents: 0 };
        if libc::poll(&mut pfd, 1, 0) != 0 {
            libc::_exit(125);
        }
        libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0);
    }
    let shared_proc = build_root(&spec, outer);
    if shared_proc {
        let _ = writeln!(std::io::stderr(), "{SHARED_PROC_MARK}");
    }
    loopback_up();
    // Before any thread starts, so every thread and program in the box is in it.
    match landlock() {
        Ok(()) => {}
        Err(e) if shared_proc => {
            let _ = writeln!(
                std::io::stderr(),
                "workshop-box: Landlock: {e}. This server shares /proc with boxes and has no Landlock, \
                 so a box could look into other programs. Workshop won't start boxes here."
            );
            std::process::exit(126);
        }
        Err(_) => {}
    }
    std::thread::spawn(relay);
    run_command(&spec)
}

/// Build the box's root filesystem and switch to it. Returns true if the
/// server's /proc had to be shared because a fresh one wasn't allowed.
fn build_root(spec: &BoxSpec, outer: libc::pid_t) -> bool {
    let check_io = |what: &str, r: std::io::Result<()>| {
        if let Err(e) = r {
            fail(what, e);
        }
    };
    // Nothing done in here may leak back to the server's mounts.
    check_io("making mounts private", mount(None, Path::new("/"), None, libc::MS_REC | libc::MS_PRIVATE, None));

    // A fresh, empty root. /tmp is private to the website (systemd PrivateTmp).
    let root = PathBuf::from(format!("/tmp/.workshop-root-{outer}"));
    check_io("root folder", std::fs::create_dir_all(&root));
    check_io(
        "root",
        mount(
            Some(Path::new("tmpfs")),
            &root,
            Some("tmpfs"),
            libc::MS_NOSUID | libc::MS_NODEV,
            Some("size=16m,mode=0755"),
        ),
    );

    // The system's programs and libraries, read-only.
    check_io("/usr", bind(Path::new("/usr"), &root.join("usr"), true));
    for d in ["bin", "sbin", "lib", "lib32", "lib64", "libx32"] {
        let host = Path::new("/").join(d);
        match std::fs::symlink_metadata(&host) {
            Ok(m) if m.file_type().is_symlink() => {
                if let Ok(target) = std::fs::read_link(&host) {
                    check_io(d, symlink(target, root.join(d)));
                }
            }
            Ok(m) if m.is_dir() => check_io(d, bind(&host, &root.join(d), true)),
            _ => {}
        }
    }

    // Just the parts of /etc that programs need; nothing with secrets.
    let etc = root.join("etc");
    check_io("/etc", std::fs::create_dir_all(&etc));
    for name in [
        "ssl",
        "ca-certificates",
        "ca-certificates.conf",
        "pki",
        "alternatives",
        "ld.so.cache",
        "ld.so.conf",
        "ld.so.conf.d",
        "localtime",
        "nsswitch.conf",
        "protocols",
        "services",
        "mime.types",
        "gai.conf",
    ] {
        let host = Path::new("/etc").join(name);
        if host.exists() {
            // Best effort: a missing piece only affects the program that needs it.
            let _ = bind(&host, &etc.join(name), true);
        }
    }
    write_file(
        &etc.join("passwd"),
        "root:x:0:0:root:/root:/usr/sbin/nologin\nbox:x:1000:1000:Claude:/home/box:/bin/bash\n",
    );
    write_file(&etc.join("group"), "root:x:0:\nbox:x:1000:\n");
    write_file(&etc.join("hostname"), "workshop\n");
    write_file(&etc.join("hosts"), "127.0.0.1 localhost workshop\n::1 localhost\n");
    // No DNS in the box: everything goes through the proxy, which looks names up itself.
    write_file(&etc.join("resolv.conf"), "nameserver 127.0.0.1\noptions timeout:1 attempts:1\n");

    for ro in &spec.read_only {
        let dst = root.join(ro.strip_prefix("/").unwrap_or(ro));
        check_io(&format!("{}", ro.display()), bind(ro, &dst, true));
    }
    check_io("/work", bind(&spec.work, &root.join("work"), false));
    check_io("/home/box", bind(&spec.home, &root.join("home/box"), false));
    check_io("proxy socket", bind(&spec.proxy_socket, &root.join("run/workshop/proxy.sock"), false));

    let tmp = root.join("tmp");
    check_io("/tmp", std::fs::create_dir_all(&tmp));
    check_io(
        "/tmp",
        mount(
            Some(Path::new("tmpfs")),
            &tmp,
            Some("tmpfs"),
            libc::MS_NOSUID | libc::MS_NODEV,
            Some(&format!("size={}m,mode=1777", spec.tmp_mb.max(64))),
        ),
    );

    // A tiny /dev with only harmless devices.
    let dev = root.join("dev");
    check_io("/dev", std::fs::create_dir_all(&dev));
    check_io(
        "/dev",
        mount(
            Some(Path::new("tmpfs")),
            &dev,
            Some("tmpfs"),
            libc::MS_NOSUID | libc::MS_NOEXEC,
            Some("size=1m,mode=0755"),
        ),
    );
    for d in ["null", "zero", "full", "random", "urandom", "tty"] {
        let _ = bind(&Path::new("/dev").join(d), &dev.join(d), false);
    }
    for (name, target) in [
        ("fd", "/proc/self/fd"),
        ("stdin", "/proc/self/fd/0"),
        ("stdout", "/proc/self/fd/1"),
        ("stderr", "/proc/self/fd/2"),
    ] {
        let _ = symlink(target, dev.join(name));
    }
    let shm = dev.join("shm");
    let _ = std::fs::create_dir_all(&shm);
    let _ = mount(
        Some(Path::new("tmpfs")),
        &shm,
        Some("tmpfs"),
        libc::MS_NOSUID | libc::MS_NODEV,
        Some("size=64m,mode=1777"),
    );

    // /proc for the box's own processes. A fresh one is refused when parts of
    // the server's /proc are covered (systemd's ProtectKernelTunables, LXC's
    // lxcfs); then the server's is shared, and Landlock (see `landlock`)
    // keeps the box out of every other program's entries.
    let proc_dir = root.join("proc");
    check_io("/proc", std::fs::create_dir_all(&proc_dir));
    let fresh = if spec.share_proc {
        Err(std::io::ErrorKind::Unsupported.into())
    } else {
        mount(
            Some(Path::new("proc")),
            &proc_dir,
            Some("proc"),
            libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC,
            None,
        )
    };
    let shared = fresh.is_err();
    if shared {
        check_io("/proc", mount(Some(Path::new("/proc")), &proc_dir, None, libc::MS_BIND | libc::MS_REC, None));
    }

    // Switch to the new root and drop the old one.
    let root_c = cstr(&root);
    let dot = CString::new(".").unwrap();
    // SAFETY: chdir/pivot_root/umount2 with valid C strings.
    unsafe {
        check("chdir", libc::chdir(root_c.as_ptr()));
        check("pivot_root", libc::syscall(libc::SYS_pivot_root, dot.as_ptr(), dot.as_ptr()) as libc::c_int);
        check("umount old root", libc::umount2(dot.as_ptr(), libc::MNT_DETACH));
        let slash = CString::new("/").unwrap();
        check("chdir /", libc::chdir(slash.as_ptr()));
    }
    // The root itself read-only too.
    let _ = mount(
        None,
        Path::new("/"),
        None,
        libc::MS_BIND | libc::MS_REMOUNT | libc::MS_RDONLY | locked_flags(Path::new("/")),
        None,
    );
    // SAFETY: sethostname with a valid buffer.
    unsafe {
        libc::sethostname(b"workshop".as_ptr() as *const libc::c_char, 8);
    }
    shared
}

/// Put the box in a Landlock domain. The kernel then refuses the box any
/// access that needs ptrace rights (`/proc/<pid>/environ`, `root`, `cwd`,
/// `fd`, `mem`…) to programs outside the box, even ones of the same user,
/// and from Landlock version 6 also signals and abstract sockets outside it.
/// Files are already limited by the box's own root, so no file rules are
/// needed; making device files is refused for good measure.
fn landlock() -> std::io::Result<()> {
    const CREATE_RULESET_VERSION: libc::c_uint = 1;
    const FS_MAKE_CHAR: u64 = 1 << 6;
    const FS_MAKE_BLOCK: u64 = 1 << 11;
    const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1;
    const SCOPE_SIGNAL: u64 = 2;
    #[repr(C)]
    struct RulesetAttr {
        handled_access_fs: u64,
        handled_access_net: u64,
        scoped: u64,
    }
    // SAFETY: the version query takes no attribute.
    let abi = unsafe {
        libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<RulesetAttr>(), 0, CREATE_RULESET_VERSION)
    };
    if abi < 1 {
        return Err(std::io::Error::last_os_error());
    }
    let attr = RulesetAttr {
        handled_access_fs: FS_MAKE_CHAR | FS_MAKE_BLOCK,
        handled_access_net: 0,
        scoped: if abi >= 6 { SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL } else { 0 },
    };
    // Older kernels only know the first field(s); pass the size they understand.
    let size = if abi >= 6 {
        24
    } else if abi >= 4 {
        16
    } else {
        8
    };
    // SAFETY: attr is a valid ruleset attribute of at least `size` bytes.
    let fd = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, &attr as *const RulesetAttr, size, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: no_new_privs is required by Landlock; restrict_self takes our ruleset fd.
    let r = unsafe {
        libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
        let r = libc::syscall(libc::SYS_landlock_restrict_self, fd as libc::c_int, 0);
        libc::close(fd as libc::c_int);
        r
    };
    if r < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
}

/// The new network namespace has only a loopback device, and it's down.
fn loopback_up() {
    // SAFETY: an ioctl on a socket we own with a zeroed, correctly sized ifreq.
    unsafe {
        let fd = libc::socket(libc::AF_INET, libc::SOCK_DGRAM | libc::SOCK_CLOEXEC, 0);
        check("socket", fd);
        let mut ifr: libc::ifreq = std::mem::zeroed();
        for (i, b) in b"lo\0".iter().enumerate() {
            ifr.ifr_name[i] = *b as libc::c_char;
        }
        check("lo flags", libc::ioctl(fd, libc::SIOCGIFFLAGS as _, &mut ifr));
        ifr.ifr_ifru.ifru_flags |= (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
        check("lo up", libc::ioctl(fd, libc::SIOCSIFFLAGS as _, &ifr));
        libc::close(fd);
    }
}

/// 127.0.0.1:3128 in the box → the app's filtering proxy.
fn relay() {
    let Ok(listener) = std::net::TcpListener::bind(("127.0.0.1", PROXY_PORT)) else { return };
    for conn in listener.incoming() {
        let Ok(tcp) = conn else { continue };
        std::thread::spawn(move || {
            let Ok(unix) = std::os::unix::net::UnixStream::connect("/run/workshop/proxy.sock") else { return };
            let (Ok(mut tcp_r), Ok(mut unix_w)) = (tcp.try_clone(), unix.try_clone()) else { return };
            let (mut unix_r, mut tcp_w) = (unix, tcp);
            let up = std::thread::spawn(move || {
                let _ = std::io::copy(&mut tcp_r, &mut unix_w);
                let _ = unix_w.shutdown(std::net::Shutdown::Write);
            });
            let mut buf = [0u8; 16 * 1024];
            loop {
                match unix_r.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tcp_w.write_all(&buf[..n]).is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = tcp_w.shutdown(std::net::Shutdown::Write);
            let _ = up.join();
        });
    }
}

/// Run the command as the box's user, then reap everything until it ends.
fn run_command(spec: &BoxSpec) -> ! {
    use std::os::unix::process::CommandExt;
    let mut cmd = std::process::Command::new(&spec.argv[0]);
    cmd.args(&spec.argv[1..]).env_clear().envs(spec.env.iter().cloned()).current_dir("/work");
    // SAFETY: prctl is async-signal-safe and runs in the child before exec.
    unsafe {
        cmd.pre_exec(|| {
            libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
            Ok(())
        });
    }
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => fail(&format!("starting {}", spec.argv[0]), e),
    };
    let main = child.id() as libc::pid_t;
    // As PID 1 we also inherit every orphan in the box: reap them all.
    loop {
        let mut status = 0;
        // SAFETY: waiting for any child of ours.
        let pid = unsafe { libc::waitpid(-1, &mut status, 0) };
        if pid < 0 {
            if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            std::process::exit(125);
        }
        if pid == main {
            let code = if libc::WIFEXITED(status) { libc::WEXITSTATUS(status) } else { 128 + libc::WTERMSIG(status) };
            std::process::exit(code);
        }
    }
}
