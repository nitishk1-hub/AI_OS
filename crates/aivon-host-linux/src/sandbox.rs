//! Sandbox tiers for the exec tool.
//!
//! Tier "Namespaced": unprivileged user+mount+net+ipc+uts namespaces,
//!   bind-mounted read-only runtime dirs, chroot into the jail, seccomp.
//!   Requires the kernel/AppArmor policy to allow unprivileged userns.
//! Tier "Seccomp":    seccomp-bpf syscall allowlist (no_new_privs) +
//!   rlimits + argument heuristics. Works unprivileged on any kernel
//!   >= 3.5 — this is the floor, and the active tier on hosts that
//!   restrict userns (e.g. Ubuntu with apparmor_restrict_unprivileged_userns).
//! Tier "Rlimit":     env_clear + rlimits only (v0 behavior).
//!
//! The tier is chosen by a live probe at daemon start, never assumed.

use std::ffi::{CStr, CString};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxTier {
    Namespaced,
    Seccomp,
    Rlimit,
}

impl SandboxTier {
    pub fn label(self) -> &'static str {
        match self {
            SandboxTier::Namespaced => "namespaced(userns+mountns+netns+seccomp)",
            SandboxTier::Seccomp => "seccomp-bpf+rlimit",
            SandboxTier::Rlimit => "rlimit-only",
        }
    }
}

fn cst(s: impl AsRef<std::ffi::OsStr>) -> &'static CStr {
    // Leaked once per daemon boot (ExecTool::new); bounded by design.
    Box::leak(CString::new(s.as_ref().to_str().unwrap_or_default()).unwrap().into_boxed_c_str())
}

const BPF_LD: u16 = 0x00;
const BPF_W: u16 = 0x00;
const BPF_ABS: u16 = 0x20;
const BPF_JMP: u16 = 0x05;
const BPF_JEQ: u16 = 0x10;
const BPF_K: u16 = 0x00;
const BPF_RET: u16 = 0x06;

const SECCOMP_RET_ALLOW: u32 = 0x7FFF_0000;
const SECCOMP_RET_ERRNO_BASE: u32 = 0x0005_0000;
const AUDIT_ARCH_X86_64: u32 = 0xC000_003E;
const AUDIT_ARCH_AARCH64: u32 = 0xB700_003E;
// struct seccomp_data { nr: i32, arch: u32, instruction_pointer: u64, args: [u64;6] }

#[cfg(target_arch = "aarch64")]
const AUDIT_ARCH_ARM64: u32 = 0xC400_003E;
// aarch64 syscall numbers (kernel 5.10+); overlap with x86_64 where
// identical, but distinct where ARM64 added new calls.
const OFF_NR: u32 = 0;
const OFF_ARCH: u32 = 4;

fn bpf_stmt(code: u16, k: u32) -> libc::sock_filter {
    libc::sock_filter { code, jt: 0, jf: 0, k }
}
fn bpf_jump(code: u16, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

/// Pure filter construction (testable without installing it).
#[cfg(target_arch = "x86_64")]
pub fn build_filter() -> Vec<libc::sock_filter> {
    let allowed = allowed_syscalls();
    let n = allowed.len();
    let mut f: Vec<libc::sock_filter> = Vec::with_capacity(n + 5);
    // [0] ld arch | [1] jeq arch | [2] ld nr | [3..3+n) entries | [3+n] DENY | [4+n] ALLOW
    f.push(bpf_stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARCH));
    f.push(bpf_jump(BPF_JMP | BPF_JEQ | BPF_K, AUDIT_ARCH_X86_64, 0, (n + 1) as u8));
    f.push(bpf_stmt(BPF_LD | BPF_W | BPF_ABS, OFF_NR));
    for (i, nr) in allowed.iter().enumerate() {
        // jt: skip ahead to ALLOW (PC + 1 + jt, ALLOW is at 4+n, entry at 3+i)
        // jf: 0 means FALL THROUGH to the next entry (BPF offsets count from
        //     the instruction AFTER the jump; jf=1 would skip one!)
        f.push(bpf_jump(BPF_JMP | BPF_JEQ | BPF_K, *nr, (n - i) as u8, 0));
    }
    f.push(bpf_stmt(BPF_RET, SECCOMP_RET_ERRNO_BASE | 1)); // EPERM
    f.push(bpf_stmt(BPF_RET, SECCOMP_RET_ALLOW));
    f
}

#[cfg(target_arch = "aarch64")]
pub fn build_filter() -> Vec<libc::sock_filter> {
    let allowed = allowed_syscalls_aarch64();
    let n = allowed.len();
    let mut f: Vec<libc::sock_filter> = Vec::with_capacity(n + 5);
    // [0] ld arch | [1] jeq arch | [2] ld nr | [3..3+n) entries | [3+n] DENY | [4+n] ALLOW
    f.push(bpf_stmt(BPF_LD | BPF_W | BPF_ABS, OFF_ARCH));
    #[cfg(target_arch = "aarch64")]
    f.push(bpf_jump(BPF_JMP | BPF_JEQ | BPF_K, AUDIT_ARCH_ARM64, 0, (n + 1) as u8));
    f.push(bpf_stmt(BPF_LD | BPF_W | BPF_ABS, OFF_NR));
    for (i, nr) in allowed.iter().enumerate() {
        // jt: skip ahead to ALLOW (PC + 1 + jt, ALLOW is at 4+n, entry at 3+i)
        // jf: 0 means FALL THROUGH to the next entry (BPF offsets count from
        //     the instruction AFTER the jump; jf=1 would skip one!)
        f.push(bpf_jump(BPF_JMP | BPF_JEQ | BPF_K, *nr, (n - i) as u8, 0));
    }
    f.push(bpf_stmt(BPF_RET, SECCOMP_RET_ERRNO_BASE | 1)); // EPERM
    f.push(bpf_stmt(BPF_RET, SECCOMP_RET_ALLOW));
    f
}

/// Install a strict, allowlist seccomp filter on the calling (child)
/// process. Call after all setup syscalls are done.
pub fn install_seccomp() -> Result<(), std::io::Error> {
    #[cfg(target_arch = "x86_64")]
    {
        let mut f = build_filter();
        let n = f.len();
        if n > 209 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "filter chain too long",
            ));
        }
        let mut prog = libc::sock_fprog { len: n as u16, filter: f.as_mut_ptr() };
        unsafe {
            let r1 = libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
            if r1 != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // sys_seccomp(SECCOMP_SET_MODE_FILTER=1, flags=0, &prog) — the
            // modern, syscall-level interface. (prctl PR_SET_SECCOMP is
            // silently degraded on recent kernels/glibc; do not use it.)
            let r2 = libc::syscall(
                libc::SYS_seccomp,
                1u64, // SECCOMP_SET_MODE_FILTER
                0u64, // flags
                &mut prog as *mut libc::sock_fprog,
            );
            if r2 != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }
    #[cfg(target_arch = "aarch64")]
    {
        let mut f = build_filter();
        let n = f.len();
        if n > 209 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "filter chain too long",
            ));
        }
        let mut prog = libc::sock_fprog { len: n as u16, filter: f.as_mut_ptr() };
        unsafe {
            let r1 = libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0);
            if r1 != 0 {
                return Err(std::io::Error::last_os_error());
            }
            let r2 = libc::syscall(
                libc::SYS_seccomp,
                1u64, // SECCOMP_SET_MODE_FILTER
                0u64, // flags
                &mut prog as *mut libc::sock_fprog,
            );
            if r2 != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "seccomp filter is only implemented for x86_64 and aarch64",
        ))
    }
}

/// Syscall allowlist for coreutils-style programs. Anything outside the
/// list returns EPERM to the child (visible failure beats silent kill).
#[cfg(target_arch = "x86_64")]
fn allowed_syscalls() -> Vec<u32> {
    [
        libc::SYS_read, libc::SYS_write, libc::SYS_open, libc::SYS_openat, libc::SYS_close,
        libc::SYS_stat, libc::SYS_fstat, libc::SYS_lstat, libc::SYS_newfstatat, libc::SYS_statx,
        libc::SYS_poll, libc::SYS_ppoll, libc::SYS_select, libc::SYS_pselect6, libc::SYS_lseek,
        libc::SYS_mmap, libc::SYS_mprotect, libc::SYS_munmap, libc::SYS_mremap, libc::SYS_msync,
        libc::SYS_mincore, libc::SYS_madvise, libc::SYS_brk, libc::SYS_getpid, libc::SYS_getuid,
        libc::SYS_getgid, libc::SYS_geteuid, libc::SYS_getegid, libc::SYS_getppid,
        libc::SYS_getpgrp, libc::SYS_setpgid, libc::SYS_setsid, libc::SYS_umask, libc::SYS_uname,
        libc::SYS_fcntl, libc::SYS_fsync, libc::SYS_fdatasync, libc::SYS_truncate,
        libc::SYS_ftruncate, libc::SYS_getdents64, libc::SYS_getcwd, libc::SYS_chdir,
        libc::SYS_fchdir, libc::SYS_rename, libc::SYS_renameat, libc::SYS_renameat2,
        libc::SYS_mkdir, libc::SYS_mkdirat, libc::SYS_rmdir, libc::SYS_link, libc::SYS_linkat,
        libc::SYS_unlink, libc::SYS_unlinkat, libc::SYS_symlink, libc::SYS_symlinkat,
        libc::SYS_readlink, libc::SYS_readlinkat, libc::SYS_chmod, libc::SYS_fchmod,
        libc::SYS_fchmodat, libc::SYS_access, libc::SYS_faccessat, libc::SYS_faccessat2,
        libc::SYS_getrlimit, libc::SYS_setrlimit, libc::SYS_prlimit64, libc::SYS_gettimeofday,
        libc::SYS_clock_gettime, libc::SYS_clock_getres, libc::SYS_clock_nanosleep,
        libc::SYS_nanosleep, libc::SYS_getgroups, libc::SYS_exit, libc::SYS_exit_group,
        libc::SYS_rt_sigaction, libc::SYS_rt_sigprocmask, libc::SYS_rt_sigreturn,
        libc::SYS_sigaltstack, libc::SYS_ioctl, libc::SYS_readv, libc::SYS_writev,
        libc::SYS_pread64, libc::SYS_pwrite64, libc::SYS_pipe, libc::SYS_pipe2, libc::SYS_dup,
        libc::SYS_dup2, libc::SYS_dup3, libc::SYS_sched_yield, libc::SYS_sched_getaffinity,
        libc::SYS_futex, libc::SYS_set_tid_address, libc::SYS_set_robust_list,
        libc::SYS_get_robust_list, libc::SYS_getrandom, libc::SYS_arch_prctl, libc::SYS_execve,
        libc::SYS_rseq, libc::SYS_close_range, libc::SYS_copy_file_range, libc::SYS_memfd_create,
        libc::SYS_epoll_create1, libc::SYS_epoll_ctl, libc::SYS_epoll_pwait,
    ]
    .iter()
    .map(|&n| n as u32)
    .collect()
}

/// Syscall allowlist for aarch64 coreutils-style programs.
///
/// arm64 has NO legacy syscalls: no open/stat/lstat/access/chmod/mkdir/
/// rmdir/rename/unlink/symlink/poll/select/pipe/dup2/pre{read,write}64/
/// sbrk/execve — only the modern variants (*at, statx, ppoll, pipe2,
/// execveat, brk, ...). This list mirrors the arm64 ABI exactly.
#[cfg(target_arch = "aarch64")]
fn allowed_syscalls_aarch64() -> Vec<u32> {
    [
        libc::SYS_read, libc::SYS_write, libc::SYS_close, libc::SYS_openat,
        libc::SYS_fstat, libc::SYS_newfstatat, libc::SYS_statx,
        libc::SYS_ppoll, libc::SYS_pselect6, libc::SYS_lseek,
        libc::SYS_mmap, libc::SYS_mprotect, libc::SYS_munmap, libc::SYS_mremap, libc::SYS_msync,
        libc::SYS_mincore, libc::SYS_madvise, libc::SYS_brk,
        libc::SYS_getpid, libc::SYS_getuid, libc::SYS_getgid, libc::SYS_geteuid,
        libc::SYS_getegid, libc::SYS_getppid, libc::SYS_getpgid, libc::SYS_setpgid,
        libc::SYS_setsid, libc::SYS_umask, libc::SYS_uname,
        libc::SYS_fcntl, libc::SYS_fsync, libc::SYS_fdatasync, libc::SYS_truncate,
        libc::SYS_ftruncate, libc::SYS_getdents64, libc::SYS_getcwd, libc::SYS_chdir,
        libc::SYS_fchdir, libc::SYS_renameat, libc::SYS_renameat2,
        libc::SYS_mkdirat, libc::SYS_linkat,
        libc::SYS_unlinkat, libc::SYS_symlinkat, libc::SYS_readlinkat,
        libc::SYS_fchmod, libc::SYS_fchmodat, libc::SYS_faccessat, libc::SYS_faccessat2,
        libc::SYS_getrlimit, libc::SYS_setrlimit, libc::SYS_prlimit64, libc::SYS_gettimeofday,
        libc::SYS_clock_gettime, libc::SYS_clock_getres, libc::SYS_clock_nanosleep,
        libc::SYS_nanosleep, libc::SYS_getgroups, libc::SYS_exit, libc::SYS_exit_group,
        libc::SYS_rt_sigaction, libc::SYS_rt_sigprocmask, libc::SYS_rt_sigreturn,
        libc::SYS_sigaltstack, libc::SYS_ioctl, libc::SYS_readv, libc::SYS_writev,
        libc::SYS_preadv, libc::SYS_pwritev, libc::SYS_pipe2, libc::SYS_dup, libc::SYS_dup3,
        libc::SYS_sched_yield, libc::SYS_sched_getaffinity,
        libc::SYS_futex, libc::SYS_set_tid_address, libc::SYS_set_robust_list,
        libc::SYS_get_robust_list, libc::SYS_getrandom,
        libc::SYS_execveat, // arm64 has no execve; glibc exec*() uses execveat
        libc::SYS_rseq, libc::SYS_close_range, libc::SYS_copy_file_range,
        libc::SYS_memfd_create, libc::SYS_openat2, libc::SYS_unshare,
        libc::SYS_epoll_create1, libc::SYS_epoll_ctl, libc::SYS_epoll_pwait,
    ]
    .iter()
    .map(|&n| n as u32)
    .collect()
}

/// Syscall allowlist for coreutils-style programs. Anything outside the
/// list returns EPERM to the child (visible failure beats silent kill).
#[cfg(target_arch = "aarch64")]
fn allowed_syscalls() -> Vec<u32> {
    allowed_syscalls_aarch64()
}

fn fmt_map(buf: &mut [u8; 32], host_id: u32) -> &[u8] {
    buf[0] = b'0';
    buf[1] = b' ';
    let digits = itoa(&mut buf[2..], host_id);
    let l = 2 + digits;
    buf[l] = b' ';
    buf[l + 1] = b'1';
    buf[l + 2] = b'\n';
    &buf[..l + 3]
}

fn itoa(buf: &mut [u8], mut v: u32) -> usize {
    let mut tmp = [0u8; 10];
    let mut i = tmp.len();
    loop {
        i -= 1;
        tmp[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let len = tmp.len() - i;
    buf[..len].copy_from_slice(&tmp[i..]);
    len
}

/// User namespace setup: unshare CLONE_NEWUSER+CLONE_NEWNS inside pre_exec.
/// SAFETY: async-signal-safe syscalls only.
pub unsafe fn setup_userns() -> bool {
    if libc::unshare(libc::CLONE_NEWUSER | libc::CLONE_NEWNS) != 0 {
        return false;
    }
    let uid = libc::getuid();
    let gid = libc::getgid();
    write_bytes(b"/proc/self/setgroups\0", b"deny\n"); // ok to fail on old kernels
    let mut uid_map = [0u8; 32];
    let mut gid_map = [0u8; 32];
    let u = fmt_map(&mut uid_map, uid);
    let g = fmt_map(&mut gid_map, gid);
    write_bytes(b"/proc/self/uid_map\0", u) && write_bytes(b"/proc/self/gid_map\0", g)
}

unsafe fn write_bytes(path: &[u8], data: &[u8]) -> bool {
    let fd = libc::open(path.as_ptr() as *const libc::c_char, libc::O_WRONLY | libc::O_CLOEXEC, 0);
    if fd < 0 {
        return false;
    }
    let r = libc::write(fd, data.as_ptr() as *const libc::c_void, data.len());
    libc::close(fd);
    r as usize == data.len()
}

/// Live probe: can we create a MAPPED unprivileged user namespace?
pub fn probe_tier() -> SandboxTier {
    let mut cmd = Command::new("/bin/true");
    cmd.env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(|| {
            if setup_userns() {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
    let userns_ok = cmd
        .spawn()
        .and_then(|mut c| c.wait())
        .map(|s| s.success())
        .unwrap_or(false);

    if userns_ok {
        SandboxTier::Namespaced
    } else if seccomp_available() {
        SandboxTier::Seccomp
    } else {
        SandboxTier::Rlimit
    }
}

fn seccomp_available() -> bool {
    // Kernel exposes the seccomp interface at all...
    std::path::Path::new("/proc/sys/kernel/seccomp").exists()
        // ...and this architecture has a compiled filter.
        && (cfg!(target_arch = "x86_64") || cfg!(target_arch = "aarch64"))
}

/// Bind-mount plan for the Namespaced tier: read-only host dirs the
/// allowlisted dynamic binaries need (loader, libc, coreutils).
/// All CStrings are precomputed once at boot — pre_exec must not allocate.
pub struct NamespaceSetup {
    binds: Vec<(&'static CStr, &'static CStr)>, // (host, jail-dest)
    jail_root: &'static CStr,
    dev_dir: &'static CStr,
    dev_null_dest: &'static CStr,
}

impl NamespaceSetup {
    pub fn new(jail: &Path) -> NamespaceSetup {
        let jail_s = jail.display().to_string();
        let jail_root = cst(&jail_s);
        let binds = ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc/alternatives"]
            .iter()
            .map(|h| (cst(h), cst(format!("{jail_s}{h}"))))
            .collect();
        let dev_dir = cst(format!("{jail_s}/dev"));
        let dev_null_dest = cst(format!("{jail_s}/dev/null"));
        NamespaceSetup { binds, jail_root, dev_dir, dev_null_dest }
    }

    /// Run namespace setup + chroot. Executes INSIDE the forked child
    /// (pre_exec). Returns false on any hard failure (caller then errors).
    pub fn apply(&self) -> bool {
        unsafe {
            if !setup_userns() {
                return false;
            }
            if libc::unshare(libc::CLONE_NEWIPC | libc::CLONE_NEWUTS | libc::CLONE_NEWNET) != 0 {
                return false;
            }
            if libc::mount(
                std::ptr::null(),
                b"/\0".as_ptr() as *const _,
                std::ptr::null(),
                libc::MS_REC | libc::MS_PRIVATE,
                std::ptr::null(),
            ) != 0
            {
                return false;
            }
            if libc::mount(
                self.jail_root.as_ptr(),
                self.jail_root.as_ptr(),
                std::ptr::null(),
                libc::MS_BIND,
                std::ptr::null(),
            ) != 0
            {
                return false;
            }
            for (host, dest) in &self.binds {
                if libc::access(host.as_ptr(), libc::F_OK) != 0 {
                    continue; // host simply lacks /lib64 etc.
                }
                libc::mkdir(dest.as_ptr(), 0o755);
                if libc::mount(
                    host.as_ptr(),
                    dest.as_ptr(),
                    std::ptr::null(),
                    libc::MS_BIND,
                    std::ptr::null(),
                ) == 0
                {
                    libc::mount(
                        host.as_ptr(),
                        dest.as_ptr(),
                        std::ptr::null(),
                        libc::MS_BIND | libc::MS_REMOUNT | libc::MS_RDONLY,
                        std::ptr::null(),
                    );
                }
            }
            // /dev/null passthrough so tools can open it
            libc::mkdir(self.dev_dir.as_ptr(), 0o755);
            let fd = libc::open(
                self.dev_null_dest.as_ptr(),
                libc::O_CREAT | libc::O_WRONLY | libc::O_CLOEXEC,
                0o666,
            );
            if fd >= 0 {
                libc::close(fd);
                libc::mount(
                    b"/dev/null\0".as_ptr() as *const _,
                    self.dev_null_dest.as_ptr(),
                    std::ptr::null(),
                    libc::MS_BIND,
                    std::ptr::null(),
                );
            }
            if libc::chroot(self.jail_root.as_ptr()) != 0 {
                return false;
            }
            libc::chdir(b"/\0".as_ptr() as *const _) == 0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier_probe_never_panics() {
        let tier = probe_tier();
        println!("probed tier: {}", tier.label());
    }

    #[test]
    fn bpf_filter_installs_in_a_child() {
        // Install in a forked child only: installing in the test process
        // would break the test harness.
        let mut cmd = Command::new("/bin/true");
        cmd.env_clear();
        cmd.stdout(std::process::Stdio::piped());
        cmd.stderr(std::process::Stdio::piped());
        unsafe {
            cmd.pre_exec(|| install_seccomp().map_err(std::io::Error::other));
        }
        let out = cmd.spawn().unwrap().wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "seccomp broke /bin/true: status={} stderr={}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}



