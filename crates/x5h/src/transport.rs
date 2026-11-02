//! Classic Bluetooth (RFCOMM/SPP) transport implemented straight over libc.
//!
//! The X5h-family printers expose the Serial Port profile, so the payload is
//! streamed through an `AF_BLUETOOTH`/`BTPROTO_RFCOMM` socket. Talking to the
//! kernel directly keeps the crate free of D-Bus or async Bluetooth stacks.

use std::os::fd::RawFd;
use std::time::Duration;

use crate::error::{Error, Result};

const AF_BLUETOOTH: i32 = 31;
const BTPROTO_RFCOMM: i32 = 3;
const SOL_BLUETOOTH: i32 = 274;
const BT_SNDTIMEO: i32 = 2;
const BT_RCVTIMEO: i32 = 3;

#[repr(C)]
struct SockAddrRc {
    rc_family: u16,
    rc_bdaddr: [u8; 6],
    rc_channel: u8,
}

/// Parse `AA:BB:CC:DD:EE:FF` (also accepts `-` separators).
pub fn parse_addr(addr: &str) -> Result<[u8; 6]> {
    let cleaned = addr.replace('-', ":");
    let parts: Vec<&str> = cleaned.split(':').collect();
    if parts.len() != 6 {
        return Err(Error::Config(format!(
            "dirección Bluetooth inválida: {addr}"
        )));
    }
    let mut out = [0u8; 6];
    for (i, part) in parts.iter().enumerate() {
        out[i] = u8::from_str_radix(part, 16)
            .map_err(|_| Error::Config(format!("dirección Bluetooth inválida: {addr}")))?;
    }
    Ok(out)
}

/// Format a bdaddr as `AA:BB:CC:DD:EE:FF`.
pub fn format_addr(addr: &[u8; 6]) -> String {
    addr.iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(":")
}

/// Blocking RFCOMM stream with timeouts and per-chunk pacing.
pub struct SppTransport {
    fd: RawFd,
    chunk: usize,
    delay: Duration,
}

impl SppTransport {
    /// Open a channel to `addr`. Fails fast (2.5 s) when the channel is closed.
    pub fn connect(addr: &str, channel: u8) -> Result<Self> {
        let bdaddr = parse_addr(addr)?;
        // BlueZ wants the address little-endian inside sockaddr_rc.
        let mut le = bdaddr;
        le.reverse();

        unsafe {
            let fd = libc::socket(AF_BLUETOOTH, libc::SOCK_STREAM, BTPROTO_RFCOMM);
            if fd < 0 {
                return Err(Error::Bluetooth(format!(
                    "no se pudo crear el socket RFCOMM: {}",
                    std::io::Error::last_os_error()
                )));
            }
            let transport = SppTransport {
                fd,
                chunk: 180,
                delay: Duration::from_millis(4),
            };

            let sa = SockAddrRc {
                rc_family: AF_BLUETOOTH as u16,
                rc_bdaddr: le,
                rc_channel: channel,
            };

            // Non-blocking connect + poll so a silent printer cannot hang us.
            let flags = libc::fcntl(fd, libc::F_GETFL, 0);
            libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            let rc = libc::connect(
                fd,
                &sa as *const SockAddrRc as *const libc::sockaddr,
                std::mem::size_of::<SockAddrRc>() as libc::socklen_t,
            );
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() != Some(libc::EINPROGRESS) {
                    return Err(Error::Bluetooth(format!(
                        "canal {channel}: {err}"
                    )));
                }
                let mut pfd = libc::pollfd {
                    fd,
                    events: libc::POLLOUT,
                    revents: 0,
                };
                let ready = libc::poll(&mut pfd, 1, 2500);
                if ready <= 0 {
                    return Err(Error::Bluetooth(format!(
                        "canal {channel}: tiempo de espera agotado"
                    )));
                }
                let mut so_error: libc::c_int = 0;
                let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
                libc::getsockopt(
                    fd,
                    libc::SOL_SOCKET,
                    libc::SO_ERROR,
                    &mut so_error as *mut _ as *mut libc::c_void,
                    &mut len,
                );
                if so_error != 0 {
                    return Err(Error::Bluetooth(format!(
                        "canal {channel}: {}",
                        std::io::Error::from_raw_os_error(so_error)
                    )));
                }
            }
            libc::fcntl(fd, libc::F_SETFL, flags);
            Ok(transport)
        }
    }

    /// Try channels 1..=`max` and return the first that connects.
    ///
    /// The printer powers itself down when idle and then refuses the first
    /// connection, so the whole channel sweep is retried once after a pause.
    pub fn connect_auto(addr: &str, max_channel: u8) -> Result<(Self, u8)> {
        let mut last = String::from("sin canales probados");
        for attempt in 0..2 {
            if attempt > 0 {
                std::thread::sleep(Duration::from_millis(600));
            }
            for channel in 1..=max_channel {
                match SppTransport::connect(addr, channel) {
                    Ok(mut transport) => {
                        transport.set_read_timeout(Duration::from_millis(800));
                        return Ok((transport, channel));
                    }
                    Err(e) => last = e.to_string(),
                }
            }
        }
        Err(Error::Bluetooth(format!(
            "ningún canal RFCOMM respondió ({last}). \
             ¿Está encendida, emparejada y desconectada de la app del móvil?"
        )))
    }

    pub fn set_chunk(&mut self, chunk: usize, delay_ms: u64) {
        self.chunk = chunk.max(16);
        self.delay = Duration::from_millis(delay_ms);
    }

    pub fn set_read_timeout(&mut self, timeout: Duration) {
        let tv = libc::timeval {
            tv_sec: timeout.as_secs() as libc::time_t,
            tv_usec: timeout.subsec_micros() as libc::suseconds_t,
        };
        unsafe {
            libc::setsockopt(
                self.fd,
                SOL_BLUETOOTH,
                BT_RCVTIMEO,
                &tv as *const libc::timeval as *const libc::c_void,
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            );
            libc::setsockopt(
                self.fd,
                SOL_BLUETOOTH,
                BT_SNDTIMEO,
                &tv as *const libc::timeval as *const libc::c_void,
                std::mem::size_of::<libc::timeval>() as libc::socklen_t,
            );
        }
    }

    fn write_chunk(&mut self, buf: &[u8]) -> Result<()> {
        let mut written = 0usize;
        while written < buf.len() {
            let rc = unsafe {
                libc::write(
                    self.fd,
                    buf[written..].as_ptr() as *const libc::c_void,
                    buf.len() - written,
                )
            };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(Error::Bluetooth(format!("escritura RFCOMM: {err}")));
            }
            written += rc as usize;
        }
        Ok(())
    }

    /// Write `data` in `chunk`-sized pieces, pausing `delay` between them.
    pub fn write_paced(&mut self, data: &[u8]) -> Result<()> {
        for piece in data.chunks(self.chunk) {
            self.write_chunk(piece)?;
            if !self.delay.is_zero() {
                std::thread::sleep(self.delay);
            }
        }
        Ok(())
    }

    /// Read up to `buf.len()` bytes; `Ok(0)` means the read timed out.
    pub fn read_timeout(&mut self, buf: &mut [u8]) -> Result<usize> {
        let rc = unsafe {
            libc::read(
                self.fd,
                buf.as_mut_ptr() as *mut libc::c_void,
                buf.len(),
            )
        };
        if rc < 0 {
            let err = std::io::Error::last_os_error();
            return match err.raw_os_error() {
                Some(libc::EINTR) => Ok(0),
                Some(libc::EAGAIN) => Ok(0),
                _ => Err(Error::Bluetooth(format!("lectura RFCOMM: {err}"))),
            };
        }
        Ok(rc as usize)
    }
}

impl Drop for SppTransport {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.fd);
        }
    }
}
