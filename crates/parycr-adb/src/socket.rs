use std::io;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::AdbError;

/// Default per-stream socket read/write timeout preventing indefinite `MSG_WAITALL` hangs.
pub const DEFAULT_IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Logical stream role determining tuned socket buffer capacities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelRole {
    Video,
    Audio,
    Control,
}

impl ChannelRole {
    /// Returns `(SO_RCVBUF, SO_SNDBUF)` target sizes in bytes.
    pub const fn buffer_sizes(self) -> (usize, usize) {
        match self {
            Self::Video => (2 * 1024 * 1024, 64 * 1024),
            Self::Audio => (256 * 1024, 32 * 1024),
            Self::Control => (64 * 1024, 64 * 1024),
        }
    }
}

/// Applies `TCP_NODELAY`, bounded timeouts, and OS-tuned buffer sizes to a TCP stream.
pub fn tune_tcp_stream(stream: &TcpStream, role: ChannelRole) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(DEFAULT_IO_TIMEOUT))?;
    stream.set_write_timeout(Some(DEFAULT_IO_TIMEOUT))?;
    let (recv_buf, send_buf) = role.buffer_sizes();
    platform::set_socket_buffers(stream, recv_buf, send_buf)
}

/// Binds a loopback TCP listener on an OS-assigned ephemeral port for reverse tunneling.
pub fn bind_ephemeral_listener() -> Result<(TcpListener, u16), AdbError> {
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0);
    let listener = TcpListener::bind(addr).map_err(AdbError::Io)?;
    let port = listener.local_addr().map_err(AdbError::Io)?.port();
    Ok((listener, port))
}

/// Accepts one connection on `listener` with a bounded polling timeout and tunes it.
pub fn accept_with_timeout(
    listener: &TcpListener,
    role: ChannelRole,
    timeout: Duration,
) -> Result<TcpStream, AdbError> {
    listener.set_nonblocking(true).map_err(AdbError::Io)?;
    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).map_err(AdbError::Io)?;
                tune_tcp_stream(&stream, role).map_err(AdbError::Io)?;
                return Ok(stream);
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(AdbError::Timeout("accepting tunnel connection"));
                }
                thread::sleep(Duration::from_millis(5));
            }
            Err(err) => return Err(AdbError::Io(err)),
        }
    }
}

/// Connects to `addr` (retrying transient refusals while `app_process` starts) and tunes it.
pub fn connect_with_retry(
    addr: SocketAddr,
    role: ChannelRole,
    timeout: Duration,
) -> Result<TcpStream, AdbError> {
    let deadline = Instant::now() + timeout;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(AdbError::Timeout("connecting to forwarded tunnel"));
        }
        let attempt_timeout = remaining.min(Duration::from_millis(250));
        match TcpStream::connect_timeout(&addr, attempt_timeout) {
            Ok(stream) => {
                tune_tcp_stream(&stream, role).map_err(AdbError::Io)?;
                return Ok(stream);
            }
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::ConnectionRefused
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::ConnectionReset
                        | io::ErrorKind::UnexpectedEof
                ) =>
            {
                if Instant::now() >= deadline {
                    return Err(AdbError::Timeout("connecting to forwarded tunnel"));
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(err) => return Err(AdbError::Io(err)),
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::io;
    use std::net::TcpStream;

    #[cfg(any(
        target_arch = "x86_64",
        target_arch = "x86",
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "riscv64",
        target_arch = "powerpc64",
        target_arch = "loongarch64"
    ))]
    pub fn set_socket_buffers(
        stream: &TcpStream,
        recv_bytes: usize,
        send_bytes: usize,
    ) -> io::Result<()> {
        use std::ffi::{c_int, c_void};
        use std::os::unix::io::AsRawFd;

        const SOL_SOCKET: c_int = 1;
        const SO_SNDBUF: c_int = 7;
        const SO_RCVBUF: c_int = 8;

        extern "C" {
            fn setsockopt(
                socket: c_int,
                level: c_int,
                option_name: c_int,
                option_value: *const c_void,
                option_len: u32,
            ) -> c_int;
        }

        let fd = stream.as_raw_fd();
        let recv_val = recv_bytes.min(i32::MAX as usize) as c_int;
        let send_val = send_bytes.min(i32::MAX as usize) as c_int;
        // SAFETY: `fd` is a valid socket owned by `stream`, and pointers refer to live `c_int` values.
        let r1 = unsafe {
            setsockopt(
                fd,
                SOL_SOCKET,
                SO_RCVBUF,
                (&recv_val as *const c_int).cast(),
                std::mem::size_of::<c_int>() as u32,
            )
        };
        if r1 != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: same invariants as above for `SO_SNDBUF`.
        let r2 = unsafe {
            setsockopt(
                fd,
                SOL_SOCKET,
                SO_SNDBUF,
                (&send_val as *const c_int).cast(),
                std::mem::size_of::<c_int>() as u32,
            )
        };
        if r2 != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    #[cfg(not(any(
        target_arch = "x86_64",
        target_arch = "x86",
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "riscv64",
        target_arch = "powerpc64",
        target_arch = "loongarch64"
    )))]
    pub fn set_socket_buffers(
        _stream: &TcpStream,
        _recv_bytes: usize,
        _send_bytes: usize,
    ) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(any(target_os = "macos", target_os = "freebsd"))]
mod platform {
    use std::ffi::{c_int, c_void};
    use std::io;
    use std::net::TcpStream;
    use std::os::unix::io::AsRawFd;

    const SOL_SOCKET: c_int = 0xffff;
    const SO_SNDBUF: c_int = 0x1001;
    const SO_RCVBUF: c_int = 0x1002;

    extern "C" {
        fn setsockopt(
            socket: c_int,
            level: c_int,
            option_name: c_int,
            option_value: *const c_void,
            option_len: u32,
        ) -> c_int;
    }

    pub fn set_socket_buffers(
        stream: &TcpStream,
        recv_bytes: usize,
        send_bytes: usize,
    ) -> io::Result<()> {
        let fd = stream.as_raw_fd();
        let recv_val = recv_bytes.min(i32::MAX as usize) as c_int;
        let send_val = send_bytes.min(i32::MAX as usize) as c_int;
        // SAFETY: `fd` is owned by `stream`, and `recv_val`/`send_val` remain live across the call.
        let r1 = unsafe {
            setsockopt(
                fd,
                SOL_SOCKET,
                SO_RCVBUF,
                (&recv_val as *const c_int).cast(),
                std::mem::size_of::<c_int>() as u32,
            )
        };
        if r1 != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: same invariants as above.
        let r2 = unsafe {
            setsockopt(
                fd,
                SOL_SOCKET,
                SO_SNDBUF,
                (&send_val as *const c_int).cast(),
                std::mem::size_of::<c_int>() as u32,
            )
        };
        if r2 != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
mod platform {
    use std::io;
    use std::net::TcpStream;
    use std::os::windows::io::AsRawSocket;

    const SOL_SOCKET: i32 = 0xffff;
    const SO_SNDBUF: i32 = 0x1001;
    const SO_RCVBUF: i32 = 0x1002;

    #[link(name = "ws2_32")]
    extern "system" {
        fn setsockopt(s: usize, level: i32, optname: i32, optval: *const u8, optlen: i32) -> i32;
    }

    pub fn set_socket_buffers(
        stream: &TcpStream,
        recv_bytes: usize,
        send_bytes: usize,
    ) -> io::Result<()> {
        let sock = stream.as_raw_socket() as usize;
        let recv_val = recv_bytes.min(i32::MAX as usize) as i32;
        let send_val = send_bytes.min(i32::MAX as usize) as i32;
        // SAFETY: `sock` is a live Winsock handle owned by `stream`, pointers target live `i32` values.
        let r1 = unsafe {
            setsockopt(
                sock,
                SOL_SOCKET,
                SO_RCVBUF,
                (&recv_val as *const i32).cast(),
                std::mem::size_of::<i32>() as i32,
            )
        };
        if r1 != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: same invariants as above.
        let r2 = unsafe {
            setsockopt(
                sock,
                SOL_SOCKET,
                SO_SNDBUF,
                (&send_val as *const i32).cast(),
                std::mem::size_of::<i32>() as i32,
            )
        };
        if r2 != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(not(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "freebsd",
    target_os = "windows"
)))]
mod platform {
    use std::io;
    use std::net::TcpStream;

    pub fn set_socket_buffers(
        _stream: &TcpStream,
        _recv_bytes: usize,
        _send_bytes: usize,
    ) -> io::Result<()> {
        Ok(())
    }
}
