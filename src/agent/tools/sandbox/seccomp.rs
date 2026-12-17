//! The Linux seccomp-bpf filter the bubblewrap backend installs with `--seccomp 3`.
//!
//! The program is plain data built here, so it compiles and its encoding is checked on any
//! host. The filter allows everything except standalone `AF_UNIX` sockets and `io_uring_setup`
//! (which could issue `socket(2)` inside the kernel), and rejects non-native ABIs.

use std::io;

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
const BPF_RET_K: u16 = 0x06;

const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
const SECCOMP_RET_ERRNO_EPERM: u32 = 0x0005_0001;

const AUDIT_ARCH_X86_64: u32 = 0xC000_003E;
const AUDIT_ARCH_AARCH64: u32 = 0xC000_00B7;
const X32_SYSCALL_BIT: u32 = 0x4000_0000;

const IO_URING_SETUP: u32 = 425;
const SOCKET_X86_64: u32 = 41;
const SOCKET_AARCH64: u32 = 198;
const AF_UNIX: u32 = 1;

const NR_OFFSET: u32 = 0;
const ARCH_OFFSET: u32 = 4;
/// `seccomp_data.args[0]` low 32 bits on little-endian x86_64 and aarch64.
const ARGS0_LOW_OFFSET: u32 = 16;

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
    let (arch, socket_nr) = if cfg!(target_arch = "aarch64") {
        (AUDIT_ARCH_AARCH64, SOCKET_AARCH64)
    } else {
        (AUDIT_ARCH_X86_64, SOCKET_X86_64)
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
    out.push(SockFilter::jeq(AF_UNIX, 0, 1));
    out.push(SockFilter::ret(SECCOMP_RET_ERRNO_EPERM));
    // Everything else, including socketpair(AF_UNIX), is allowed.
    out.push(SockFilter::ret(SECCOMP_RET_ALLOW));
    out
}

/// The filter as native-endian BPF bytes, ready to feed to bwrap's `--seccomp 3`.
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

/// Attaches `program` to `command` as fd 3 in the child, for bwrap's `--seccomp 3`.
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
            if source != 3 && libc::dup2(source, 3) < 0 {
                return Err(io::Error::last_os_error());
            }
            // `dup2` clears FD_CLOEXEC on the new fd, but the source may already be fd 3.
            if libc::fcntl(3, libc::F_SETFD, 0) < 0 {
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
    fn the_program_checks_the_native_arch_then_denies_io_uring_and_af_unix_sockets() {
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
                (0x15, 0, 1, 1),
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
                (0x15, 0, 1, 1),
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
    fn attach_makes_the_program_fd_three_in_the_child() {
        let bytes = b"seccomp bytes";
        let mut command = std::process::Command::new("/bin/sh");
        command
            .args(["-c", "cat <&3"])
            .stdout(std::process::Stdio::piped());
        attach(&mut command, bytes).unwrap();
        let output = command.output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert_eq!(output.stdout, bytes);
    }
}
