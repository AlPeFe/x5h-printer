//! High-level device object: connect, print, query, feed.

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::bitmap::Bitmap;
use crate::error::{Error, Result};
use crate::profile::Profile;
use crate::protocol::{self, JobOptions, Reply, ReplyDecoder};
use crate::transport::SppTransport;

/// A connected printer.
pub struct Printer {
    transport: SppTransport,
    profile: Profile,
    options: JobOptions,
    decoder: ReplyDecoder,
    address: String,
    channel: u8,
    pub log: Vec<String>,
}

impl Printer {
    pub fn connect(address: &str, channel: u8, profile: Profile) -> Result<Self> {
        let mut transport = SppTransport::connect(address, channel)?;
        transport.set_chunk(profile.chunk, profile.delay_ms);
        transport.set_read_timeout(Duration::from_millis(800));
        Ok(Self {
            transport,
            profile,
            options: JobOptions::for_profile(&profile),
            decoder: ReplyDecoder::new(),
            address: address.to_string(),
            channel,
            log: vec![format!("conectado a {address} canal {channel}")],
        })
    }

    pub fn connect_auto(address: &str, profile: Profile) -> Result<Self> {
        let (mut transport, channel) = SppTransport::connect_auto(address, 8)?;
        transport.set_chunk(profile.chunk, profile.delay_ms);
        Ok(Self {
            transport,
            profile,
            options: JobOptions::for_profile(&profile),
            decoder: ReplyDecoder::new(),
            address: address.to_string(),
            channel,
            log: vec![format!("conectado a {address} canal {channel}")],
        })
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn channel(&self) -> u8 {
        self.channel
    }

    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    pub fn options(&self) -> &JobOptions {
        &self.options
    }

    pub fn set_profile(&mut self, profile: Profile) {
        self.profile = profile;
        self.options = JobOptions::for_profile(&profile);
        self.transport.set_chunk(profile.chunk, profile.delay_ms);
    }

    pub fn set_options(&mut self, options: JobOptions) {
        self.options = options;
    }

    pub fn job_bytes(&self, bitmap: &Bitmap) -> Vec<u8> {
        protocol::build_job(bitmap, &self.options, &self.profile)
    }

    fn note(&mut self, message: impl Into<String>) {
        self.log.push(message.into());
        if self.log.len() > 200 {
            self.log.remove(0);
        }
    }

    /// Send a prepared byte stream, paced per profile.
    pub fn send(&mut self, data: &[u8]) -> Result<usize> {
        let started = Instant::now();
        self.transport.write_paced(data)?;
        self.note(format!(
            "enviados {} B en {} ms",
            data.len(),
            started.elapsed().as_millis()
        ));
        Ok(data.len())
    }

    /// Encode and print one bitmap; returns the number of bytes written.
    pub fn print_bitmap(&mut self, bitmap: &Bitmap) -> Result<usize> {
        let job = self.job_bytes(bitmap);
        self.note(format!(
            "job {}x{} px → {} B (rle={}, speed={}, energy={})",
            bitmap.width,
            bitmap.height,
            job.len(),
            self.options.rle,
            self.options.speed,
            self.options.energy
        ));
        self.send(&job)
    }

    fn drain_replies(&mut self, wait: Duration) -> Result<Vec<Reply>> {
        let deadline = Instant::now() + wait;
        let mut replies = Vec::new();
        let mut buf = [0u8; 512];
        while Instant::now() < deadline {
            let read = self.transport.read_timeout(&mut buf)?;
            if read == 0 {
                break;
            }
            replies.extend(self.decoder.feed(&buf[..read]));
            if !replies.is_empty() {
                break;
            }
        }
        for reply in &replies {
            self.note(format!(
                "respuesta op={:#04X} flags={:#04X} payload={}",
                reply.opcode,
                reply.flags,
                hex(reply.payload.as_slice())
            ));
        }
        Ok(replies)
    }

    /// Query device state (`0xA3`) and return whatever the printer answers.
    pub fn query_state(&mut self) -> Result<Vec<Reply>> {
        let packet = protocol::frame(protocol::OP_DEV_STATE, &[0x00]);
        self.transport.write_paced(&packet)?;
        self.drain_replies(Duration::from_millis(900))
    }

    /// Advance paper by `steps` paper packets.
    pub fn feed(&mut self, steps: u8) -> Result<()> {
        let payload: [u8; 2] = if self.profile.dpi == 300 {
            [0x48, 0x00]
        } else {
            [0x30, 0x00]
        };
        let mut job = Vec::new();
        for _ in 0..steps.max(1) {
            job.extend_from_slice(&protocol::frame(protocol::OP_PAPER, &payload));
        }
        self.send(&job)?;
        Ok(())
    }

    /// Send an arbitrary hex string (advanced/testing escape hatch).
    pub fn send_hex(&mut self, hex_str: &str) -> Result<usize> {
        let cleaned: String = hex_str.chars().filter(|c| !c.is_whitespace()).collect();
        if cleaned.len() % 2 != 0 {
            return Err(Error::Config("el hex debe tener longitud par".into()));
        }
        let mut bytes = Vec::with_capacity(cleaned.len() / 2);
        for i in (0..cleaned.len()).step_by(2) {
            let byte = u8::from_str_radix(&cleaned[i..i + 2], 16)
                .map_err(|_| Error::Config(format!("hex inválido: {}", &cleaned[i..i + 2])))?;
            bytes.push(byte);
        }
        self.send(&bytes)
    }
}

pub fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}

/// One Bluetooth device seen during a scan.
#[derive(Debug, Clone)]
pub struct Discovered {
    pub address: String,
    pub name: String,
    /// Whether the advertised name matches a known mini-printer family.
    pub is_printer: bool,
}

fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            for c2 in chars.by_ref() {
                if c2.is_ascii_alphabetic() {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Scan for nearby Bluetooth devices through `bluetoothctl`.
pub fn scan(seconds: u64) -> Result<Vec<Discovered>> {
    let seconds = seconds.clamp(3, 30);
    let output = Command::new("bluetoothctl")
        .args(["--timeout", &seconds.to_string(), "scan", "on"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| Error::Bluetooth(format!("no se pudo ejecutar bluetoothctl: {e}")))?;

    let raw = strip_ansi(&String::from_utf8_lossy(&output.stdout));
    let mut found: Vec<Discovered> = Vec::new();

    let mut upsert = |address: &str, name: &str| {
        if let Some(entry) = found.iter_mut().find(|d| d.address == address) {
            if !name.is_empty() && !name.contains('-') {
                entry.name = name.to_string();
            }
        } else {
            let upper = name.to_ascii_uppercase();
            let is_printer = Profile::NAME_HINTS
                .iter()
                .any(|hint| upper.starts_with(hint));
            found.push(Discovered {
                address: address.to_string(),
                name: name.to_string(),
                is_printer,
            });
        }
    };

    for line in raw.split(['\r', '\n']) {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("[NEW] Device ") {
            if let Some((addr, name)) = rest.split_once(' ') {
                upsert(addr.trim(), name.trim());
            }
        } else if let Some(rest) = line.strip_prefix("[CHG] Device ") {
            if let Some((addr, tail)) = rest.split_once(" Name: ") {
                upsert(addr.trim(), tail.trim());
            }
        }
    }

    found.sort_by(|a, b| b.is_printer.cmp(&a.is_printer).then(a.name.cmp(&b.name)));
    Ok(found)
}

/// Trust + pair through `bluetoothctl` (no-op when already bonded).
pub fn pair(address: &str) -> Result<String> {
    let mut child = Command::new("bluetoothctl")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::Bluetooth(format!("no se pudo ejecutar bluetoothctl: {e}")))?;
    {
        use std::io::Write;
        let stdin = child
            .stdin
            .as_mut()
            .ok_or_else(|| Error::Bluetooth("stdin no disponible".into()))?;
        let script = format!("trust {address}\npair {address}\nquit\n");
        stdin
            .write_all(script.as_bytes())
            .map_err(|e| Error::Bluetooth(e.to_string()))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| Error::Bluetooth(e.to_string()))?;
    let text = strip_ansi(&format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ));
    if text.contains("Pairing successful") || text.contains("AlreadyExists") {
        Ok("emparejado".into())
    } else if text.contains("Failed") || text.contains("failed") {
        Err(Error::Bluetooth(
            "el emparejamiento falló; enciende la impresora y reintenta".into(),
        ))
    } else {
        Ok("sin cambios (posiblemente ya emparejada)".into())
    }
}
