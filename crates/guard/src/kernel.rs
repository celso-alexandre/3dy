#![allow(unsafe_code)]

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

pub const READ_FILE: u64 = 1 << 2;
pub const READ_DIR: u64 = 1 << 3;
pub const WRITE_FILE: u64 = 1 << 1;
pub const REMOVE_DIR: u64 = 1 << 4;
pub const REMOVE_FILE: u64 = 1 << 5;
pub const MAKE_DIR: u64 = 1 << 7;
pub const MAKE_REG: u64 = 1 << 8;
pub const REFER: u64 = 1 << 13;
pub const TRUNCATE: u64 = 1 << 14;
pub const IOCTL_DEV: u64 = 1 << 15;
pub const RESOLVE_UNIX: u64 = 1 << 16;
const EVERY_FILE_RIGHT: u64 = (1 << 17) - 1;
const TCP: u64 = 0b0011;
const TCP_AND_UDP: u64 = 0b1111;
pub const CONNECT_TCP: u64 = 1 << 1;
pub const BIND_UDP: u64 = 1 << 2;
pub const SEND_UDP: u64 = 1 << 3;
const ABSTRACT_SOCKETS: u64 = 0b01;
const SIGNALS: u64 = 0b10;
pub const FILE_RIGHTS: u64 = READ_FILE | WRITE_FILE | TRUNCATE | IOCTL_DEV | RESOLVE_UNIX;
pub const LEAST_VERSION: i64 = 9;
pub const LEAST_VERSION_FOR_DOWNLOADS: i64 = 10;
const VERSION: libc::c_uint = 1;
const SET_SIGNAL: libc::c_int = 10;
const PATH_BENEATH: libc::c_int = 1;
const NETWORK_PORT: libc::c_int = 2;
const QUIET: libc::c_uint = 1;

#[repr(C)]
struct Ruleset {
    files: u64,
    network: u64,
    scoped: u64,
}

#[repr(C, packed)]
struct PathRule {
    rights: u64,
    parent: i32,
}

#[repr(C)]
struct PortRule {
    rights: u64,
    port: u64,
}

fn checked(result: libc::c_long) -> io::Result<libc::c_long> {
    if result < 0 { Err(io::Error::last_os_error()) } else { Ok(result) }
}

pub fn local_time(seconds: u64) -> Option<String> {
    let seconds = libc::time_t::try_from(seconds).ok()?;
    let mut told: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&seconds, &mut told) }.is_null() {
        return None;
    }
    Some(format!("{:04}-{:02}-{:02} {:02}:{:02}", told.tm_year + 1900, told.tm_mon + 1, told.tm_mday, told.tm_hour, told.tm_min))
}

pub fn is_being_written(file: BorrowedFd) -> bool {
    let file = file.as_raw_fd();
    let ask = |what: libc::c_int, value: libc::c_int| unsafe { libc::fcntl(file, what, value) };
    if ask(SET_SIGNAL, libc::SIGURG) < 0 {
        return false;
    }
    if ask(libc::F_SETLEASE, libc::F_RDLCK) < 0 {
        return io::Error::last_os_error().raw_os_error() == Some(libc::EAGAIN);
    }
    ask(libc::F_SETLEASE, libc::F_UNLCK);
    false
}

pub fn landlock_version() -> i64 {
    unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, std::ptr::null::<Ruleset>(), 0_usize, VERSION) }
}

pub fn new_ruleset(needs_abstract_sockets: bool, downloads: bool) -> io::Result<OwnedFd> {
    let scoped = if needs_abstract_sockets { SIGNALS } else { SIGNALS | ABSTRACT_SOCKETS };
    let rules = Ruleset { files: EVERY_FILE_RIGHT, network: if downloads { TCP_AND_UDP } else { TCP }, scoped };
    let made = checked(unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, &raw const rules, size_of::<Ruleset>(), 0) })?;
    Ok(unsafe { OwnedFd::from_raw_fd(made as i32) })
}

pub fn add_rule(rules: &OwnedFd, place: BorrowedFd, rights: u64) -> io::Result<()> {
    let rule = PathRule { rights, parent: place.as_raw_fd() };
    checked(unsafe { libc::syscall(libc::SYS_landlock_add_rule, rules.as_raw_fd(), PATH_BENEATH, &raw const rule, 0) })?;
    Ok(())
}

pub fn add_port(rules: &OwnedFd, port: u16, rights: u64) -> io::Result<()> {
    let rule = PortRule { rights, port: port.into() };
    checked(unsafe { libc::syscall(libc::SYS_landlock_add_rule, rules.as_raw_fd(), NETWORK_PORT, &raw const rule, 0) })?;
    Ok(())
}

pub fn enter_ruleset(rules: &OwnedFd) -> io::Result<()> {
    checked(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) }.into())?;
    checked(unsafe { libc::syscall(libc::SYS_landlock_restrict_self, rules.as_raw_fd(), QUIET) })?;
    Ok(())
}

const LOAD: u16 = (libc::BPF_LD | libc::BPF_W | libc::BPF_ABS) as u16;
const IS_EQUAL: u16 = (libc::BPF_JMP | libc::BPF_JEQ | libc::BPF_K) as u16;
const IS_AT_LEAST: u16 = (libc::BPF_JMP | libc::BPF_JGE | libc::BPF_K) as u16;
const HAS_ANY: u16 = (libc::BPF_JMP | libc::BPF_JSET | libc::BPF_K) as u16;
const ANSWER: u16 = (libc::BPF_RET | libc::BPF_K) as u16;
const NUMBER: u32 = 0;
const ARCHITECTURE: u32 = 4;
const FIRST_ARGUMENT: u32 = 16;
const X86_64: u32 = 0xC000_003E;
const OTHER_NUMBERS: u32 = 0x4000_0000;
const NEW_NAMESPACES: u32 = (libc::CLONE_NEWUSER
    | libc::CLONE_NEWNS
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWNET
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUTS
    | libc::CLONE_NEWCGROUP) as u32;
const REFUSED: [libc::c_long; 36] = [
    libc::SYS_execve,
    libc::SYS_execveat,
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_process_madvise,
    libc::SYS_pidfd_getfd,
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
    libc::SYS_fsopen,
    libc::SYS_fsmount,
    libc::SYS_move_mount,
    libc::SYS_open_tree,
    libc::SYS_mount_setattr,
    libc::SYS_add_key,
    libc::SYS_request_key,
    libc::SYS_keyctl,
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    libc::SYS_kexec_load,
    libc::SYS_open_by_handle_at,
    libc::SYS_name_to_handle_at,
    libc::SYS_acct,
    libc::SYS_swapon,
    libc::SYS_personality,
];

const fn step(code: u16, value: u32, yes: u8, no: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt: yes, jf: no, k: value }
}

const fn fails_with(error: i32) -> libc::sock_filter {
    step(ANSWER, libc::SECCOMP_RET_ERRNO | error as u32, 0, 0)
}

fn filter(downloads: bool) -> Vec<libc::sock_filter> {
    let stop = step(ANSWER, libc::SECCOMP_RET_KILL_PROCESS, 0, 0);
    let mut steps = vec![step(LOAD, ARCHITECTURE, 0, 0), step(IS_EQUAL, X86_64, 1, 0), stop];
    steps.extend([step(LOAD, NUMBER, 0, 0), step(IS_AT_LEAST, OTHER_NUMBERS, 0, 1), stop]);
    for number in REFUSED {
        steps.extend([step(IS_EQUAL, number as u32, 0, 1), fails_with(libc::EPERM)]);
    }
    steps.extend([step(IS_EQUAL, libc::SYS_clone3 as u32, 0, 1), fails_with(libc::ENOSYS)]);
    let families_end = if downloads { 8 } else { 6 };
    steps.extend([
        step(IS_EQUAL, libc::SYS_clone as u32, 0, 3),
        step(LOAD, FIRST_ARGUMENT, 0, 0),
        step(HAS_ANY, NEW_NAMESPACES, 0, families_end),
        fails_with(libc::EPERM),
    ]);
    let families: &[libc::c_int] = if downloads { &[libc::AF_UNIX, libc::AF_INET, libc::AF_INET6] } else { &[libc::AF_UNIX] };
    let count = families.len() as u8;
    steps.extend([step(IS_EQUAL, libc::SYS_socket as u32, 0, count + 3), step(LOAD, FIRST_ARGUMENT, 0, 0)]);
    steps.extend(families.iter().zip(0..).map(|(family, position)| step(IS_EQUAL, *family as u32, count - position, 0)));
    steps.extend([
        fails_with(libc::EAFNOSUPPORT),
        step(ANSWER, libc::SECCOMP_RET_ALLOW, 0, 0),
        step(ANSWER, libc::SECCOMP_RET_ALLOW, 0, 0),
    ]);
    steps
}

#[cfg(target_arch = "x86_64")]
pub fn refuse_calls(downloads: bool) -> io::Result<()> {
    let mut steps = filter(downloads);
    let program = libc::sock_fprog { len: steps.len() as u16, filter: steps.as_mut_ptr() };
    let result = unsafe {
        libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, libc::SECCOMP_FILTER_FLAG_TSYNC, &raw const program)
    };
    match checked(result)? {
        0 => Ok(()),
        _ => Err(io::Error::other("a thread kept its rights")),
    }
}

#[cfg(not(target_arch = "x86_64"))]
pub fn refuse_calls(_: bool) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

pub fn is_alone() -> bool {
    std::fs::read_dir("/proc/self/task").is_ok_and(|threads| threads.count() == 1)
}
