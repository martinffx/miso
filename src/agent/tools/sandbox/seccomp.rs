//! The Linux seccomp-bpf filter the bubblewrap backend installs with `--seccomp`.
//!
//! The program is plain data built here, so it compiles and its encoding is checked on any
//! host. The filter allows everything except standalone `AF_UNIX` sockets, `AF_UNIX`
//! socketpairs that are not stream or seqpacket, and `io_uring_setup` (which could issue
//! `socket(2)` inside the kernel), and rejects non-native ABIs.

use std::io;
use std::os::unix::io::RawFd;

/// The child fd bwrap reads the seccomp filter from (`--seccomp`).
pub(crate) const SECCOMP_FD: RawFd = 3;

/// `struct sock_filter` from `linux/filter.h`; layout is `code, jt, jf, k` (8 bytes).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SockFilter {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

const BPF_LD_W_ABS: u16 = 0x20;
const BPF_JMP_JEQ_K: u16 = 0x15;
const BPF_JMP_JGE_K: u16 = 0x35;
const BPF_ALU_AND_K: u16 = 0x54;
const BPF_RET_K: u16 = 0x06;

const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
const SECCOMP_RET_ERRNO_EPERM: u32 = 0x0005_0001;

const AUDIT_ARCH_X86_64: u32 = 0xC000_003E;
const AUDIT_ARCH_AARCH64: u32 = 0xC000_00B7;
const X32_SYSCALL_BIT: u32 = 0x4000_0000;

const IO_URING_SETUP: u32 = 425;
const SOCKET_X86_64: u32 = 41;
const SOCKET_AARCH64: u32 = 198;
const SOCKETPAIR_X86_64: u32 = 53;
const SOCKETPAIR_AARCH64: u32 = 199;
const AF_UNIX: u32 = 1;
const SOCK_TYPE_MASK: u32 = 0xF;
const SOCK_STREAM: u32 = 1;
const SOCK_SEQPACKET: u32 = 5;

const NR_OFFSET: u32 = 0;
const ARCH_OFFSET: u32 = 4;
/// `seccomp_data.args[0]` low 32 bits on little-endian x86_64 and aarch64.
const ARGS0_LOW_OFFSET: u32 = 16;
/// `seccomp_data.args[1]` low 32 bits on little-endian x86_64 and aarch64.
const ARGS1_LOW_OFFSET: u32 = 24;

impl SockFilter {
    fn load_abs(offset: u32) -> Self {
        Self {
            code: BPF_LD_W_ABS,
            jt: 0,
            jf: 0,
            k: offset,
        }
    }

    fn jeq(k: u32, jt: u8, jf: u8) -> Self {
        Self {
            code: BPF_JMP_JEQ_K,
            jt,
            jf,
            k,
        }
    }

    fn jge(k: u32, jt: u8, jf: u8) -> Self {
        Self {
            code: BPF_JMP_JGE_K,
            jt,
            jf,
            k,
        }
    }

    fn and(k: u32) -> Self {
        Self {
            code: BPF_ALU_AND_K,
            jt: 0,
            jf: 0,
            k,
        }
    }

    fn ret(k: u32) -> Self {
        Self {
            code: BPF_RET_K,
            jt: 0,
            jf: 0,
            k,
        }
    }
}

/// The filter instructions.
fn instructions() -> Vec<SockFilter> {
    let (arch, socket_nr, socketpair_nr) = if cfg!(target_arch = "aarch64") {
        (AUDIT_ARCH_AARCH64, SOCKET_AARCH64, SOCKETPAIR_AARCH64)
    } else {
        (AUDIT_ARCH_X86_64, SOCKET_X86_64, SOCKETPAIR_X86_64)
    };
    let mut out = Vec::new();
    // Only the native audit arch: rejects 32-bit compat ABIs.
    out.push(SockFilter::load_abs(ARCH_OFFSET));
    out.push(SockFilter::jeq(arch, 1, 0));
    out.push(SockFilter::ret(SECCOMP_RET_ERRNO_EPERM));
    if cfg!(target_arch = "x86_64") {
        // x32 syscalls share the x86_64 audit arch but set a bit in the syscall number.
        out.push(SockFilter::load_abs(NR_OFFSET));
        out.push(SockFilter::jge(X32_SYSCALL_BIT, 0, 1));
        out.push(SockFilter::ret(SECCOMP_RET_ERRNO_EPERM));
    }
    // io_uring can issue socket(2) in the kernel, bypassing the next rule.
    out.push(SockFilter::load_abs(NR_OFFSET));
    out.push(SockFilter::jeq(IO_URING_SETUP, 0, 1));
    out.push(SockFilter::ret(SECCOMP_RET_ERRNO_EPERM));
    // socket(AF_UNIX, ...) is denied; other domains (loopback TCP) pass.
    out.push(SockFilter::jeq(socket_nr, 0, 3));
    out.push(SockFilter::load_abs(ARGS0_LOW_OFFSET));
    out.push(SockFilter::jeq(AF_UNIX, 0, 9));
    out.push(SockFilter::ret(SECCOMP_RET_ERRNO_EPERM));
    // Only stream and seqpacket AF_UNIX socketpairs are allowed: the kernel turns SOCK_RAW
    // into a datagram socket, so any other type can address host Unix datagram sockets.
    out.push(SockFilter::jeq(socketpair_nr, 0, 7));
    out.push(SockFilter::load_abs(ARGS0_LOW_OFFSET));
    out.push(SockFilter::jeq(AF_UNIX, 0, 5));
    out.push(SockFilter::load_abs(ARGS1_LOW_OFFSET));
    out.push(SockFilter::and(SOCK_TYPE_MASK));
    out.push(SockFilter::jeq(SOCK_STREAM, 2, 0));
    out.push(SockFilter::jeq(SOCK_SEQPACKET, 1, 0));
    out.push(SockFilter::ret(SECCOMP_RET_ERRNO_EPERM));
    // Everything else is allowed.
    out.push(SockFilter::ret(SECCOMP_RET_ALLOW));
    out
}

/// The filter as native-endian BPF bytes, ready to feed to bwrap on `SECCOMP_FD`.
pub(crate) fn program() -> Vec<u8> {
    let instructions = instructions();
    let mut bytes = Vec::with_capacity(instructions.len() * std::mem::size_of::<SockFilter>());
    for instruction in instructions {
        bytes.extend_from_slice(&instruction.code.to_ne_bytes());
        bytes.push(instruction.jt);
        bytes.push(instruction.jf);
        bytes.extend_from_slice(&instruction.k.to_ne_bytes());
    }
    bytes
}

/// Attaches `program` to `command` as `SECCOMP_FD` in the child, for bwrap's `--seccomp`.
pub(crate) fn attach(command: &mut std::process::Command, program: &[u8]) -> io::Result<()> {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;

    let mut file = tempfile::tempfile()?;
    file.write_all(program)?;
    file.seek(SeekFrom::Start(0))?;
    // SAFETY: between fork and exec the closure calls only async-signal-safe functions
    // (`as_raw_fd`, `dup2`, `fcntl`) and turns errno into an `io::Error`. The `File` stays
    // alive in the closure, so its descriptor is open until the command has spawned.
    unsafe {
        command.pre_exec(move || {
            let source = file.as_raw_fd();
            if source != SECCOMP_FD && libc::dup2(source, SECCOMP_FD) < 0 {
                return Err(io::Error::last_os_error());
            }
            // `dup2` clears FD_CLOEXEC on the new fd, but the source may already be `SECCOMP_FD`.
            if libc::fcntl(SECCOMP_FD, libc::F_SETFD, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_program_denies_io_uring_af_unix_sockets_and_unsafe_socketpairs() {
        let expected: Vec<(u16, u8, u8, u32)> = if cfg!(target_arch = "aarch64") {
            vec![
                (0x20, 0, 0, 4),
                (0x15, 1, 0, 0xC000_00B7),
                (0x06, 0, 0, 0x0005_0001),
                (0x20, 0, 0, 0),
                (0x15, 0, 1, 425),
                (0x06, 0, 0, 0x0005_0001),
                (0x15, 0, 3, 198),
                (0x20, 0, 0, 16),
                (0x15, 0, 9, 1),
                (0x06, 0, 0, 0x0005_0001),
                (0x15, 0, 7, 199),
                (0x20, 0, 0, 16),
                (0x15, 0, 5, 1),
                (0x20, 0, 0, 24),
                (0x54, 0, 0, 0xF),
                (0x15, 2, 0, 1),
                (0x15, 1, 0, 5),
                (0x06, 0, 0, 0x0005_0001),
                (0x06, 0, 0, 0x7fff_0000),
            ]
        } else {
            vec![
                (0x20, 0, 0, 4),
                (0x15, 1, 0, 0xC000_003E),
                (0x06, 0, 0, 0x0005_0001),
                (0x20, 0, 0, 0),
                (0x35, 0, 1, 0x4000_0000),
                (0x06, 0, 0, 0x0005_0001),
                (0x20, 0, 0, 0),
                (0x15, 0, 1, 425),
                (0x06, 0, 0, 0x0005_0001),
                (0x15, 0, 3, 41),
                (0x20, 0, 0, 16),
                (0x15, 0, 9, 1),
                (0x06, 0, 0, 0x0005_0001),
                (0x15, 0, 7, 53),
                (0x20, 0, 0, 16),
                (0x15, 0, 5, 1),
                (0x20, 0, 0, 24),
                (0x54, 0, 0, 0xF),
                (0x15, 2, 0, 1),
                (0x15, 1, 0, 5),
                (0x06, 0, 0, 0x0005_0001),
                (0x06, 0, 0, 0x7fff_0000),
            ]
        };
        let actual: Vec<_> = instructions()
            .into_iter()
            .map(|i| (i.code, i.jt, i.jf, i.k))
            .collect();
        assert_eq!(actual, expected);

        let bytes = program();
        assert_eq!(bytes.len(), expected.len() * 8);
        // Little-endian hosts: the first instruction is `LD W ABS 4`.
        assert_eq!(&bytes[..8], &[0x20, 0, 0, 0, 4, 0, 0, 0]);
    }

    #[test]
    fn attach_makes_the_program_the_seccomp_fd_in_the_child() {
        let bytes = b"seccomp bytes";
        let mut command = std::process::Command::new("/bin/sh");
        let read = format!("cat <&{SECCOMP_FD}");
        command
            .args(["-c", &read])
            .stdout(std::process::Stdio::piped());
        attach(&mut command, bytes).unwrap();
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, bytes);
    }
}
