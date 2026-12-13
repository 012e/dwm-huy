//! Pure-Rust PulseAudio Native Protocol client and `pamixer` fallback parser.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

// PulseAudio native protocol constants.
const PA_COMMAND_ERROR: u32 = 0;
const PA_COMMAND_REPLY: u32 = 2;
const PA_COMMAND_AUTH: u32 = 8;
const PA_COMMAND_SET_CLIENT_NAME: u32 = 9;
const PA_COMMAND_GET_SERVER_INFO: u32 = 20;
const PA_COMMAND_GET_SINK_INFO: u32 = 21;
const PA_COMMAND_SUBSCRIBE: u32 = 35;

const PA_INVALID_INDEX: u32 = 0xFFFF_FFFF;
const PA_PROTOCOL_VERSION: u32 = 35;
const PA_SUBSCRIPTION_MASK_SINK: u32 = 0x0001;
const PA_SUBSCRIPTION_MASK_SERVER: u32 = 0x0080;
const PA_VOLUME_NORM: u64 = 0x0001_0000;
const PA_FRAME_HEADER_LEN: usize = 20;
const PA_MAX_PACKET_LEN: usize = 256 * 1024;
const PA_IO_TIMEOUT: Duration = Duration::from_millis(200);

const PA_TAG_STRING: u8 = b't';
const PA_TAG_STRING_NULL: u8 = b'N';
const PA_TAG_U32: u8 = b'L';
const PA_TAG_BOOLEAN_TRUE: u8 = b'1';
const PA_TAG_BOOLEAN_FALSE: u8 = b'0';
const PA_TAG_SAMPLE_SPEC: u8 = b'a';
const PA_TAG_ARBITRARY: u8 = b'x';
const PA_TAG_CHANNEL_MAP: u8 = b'm';
const PA_TAG_CVOLUME: u8 = b'v';
const PA_TAG_PROPLIST: u8 = b'P';

/// Parse `pamixer --get-volume-human` output (`"muted"` or `"50%"`) into `(muted, volume_str)`.
pub fn parse_pamixer_human(raw: &str) -> Option<(bool, &str)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("muted") {
        return Some((true, ""));
    }
    let digits = trimmed.strip_suffix('%').unwrap_or(trimmed).trim();
    if digits.is_empty() {
        None
    } else {
        Some((false, digits))
    }
}

/// Convert average PulseAudio cvolume channel value to rounded percentage matching `pamixer`.
#[inline]
pub const fn pa_cvolume_avg_to_percent(channel_sum: u64, channels: u8) -> u32 {
    if channels == 0 {
        return 0;
    }
    let avg = channel_sum / (channels as u64);
    ((avg * 100 + (PA_VOLUME_NORM / 2)) / PA_VOLUME_NORM) as u32
}

struct PaReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> PaReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take_byte(&mut self) -> Option<u8> {
        let b = *self.buf.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn take_bytes(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn read_u32(&mut self) -> Option<u32> {
        if self.take_byte()? != PA_TAG_U32 {
            return None;
        }
        let b = self.take_bytes(4)?;
        Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn read_string(&mut self) -> Option<Option<&'a str>> {
        match self.take_byte()? {
            PA_TAG_STRING_NULL => Some(None),
            PA_TAG_STRING => {
                let rest = self.buf.get(self.pos..)?;
                let nul = rest.iter().position(|&b| b == 0)?;
                let s = std::str::from_utf8(&rest[..nul]).ok()?;
                self.pos += nul + 1;
                Some(Some(s))
            }
            _ => None,
        }
    }

    fn skip_sample_spec(&mut self) -> Option<()> {
        if self.take_byte()? != PA_TAG_SAMPLE_SPEC {
            return None;
        }
        self.take_bytes(6)?;
        Some(())
    }

    fn skip_channel_map(&mut self) -> Option<()> {
        if self.take_byte()? != PA_TAG_CHANNEL_MAP {
            return None;
        }
        let channels = usize::from(self.take_byte()?);
        self.take_bytes(channels)?;
        Some(())
    }

    fn read_cvolume_percent(&mut self) -> Option<u32> {
        if self.take_byte()? != PA_TAG_CVOLUME {
            return None;
        }
        let channels = self.take_byte()?;
        let raw = self.take_bytes(usize::from(channels) * 4)?;
        let mut sum = 0u64;
        for &chunk in raw.as_chunks::<4>().0 {
            sum += u64::from(u32::from_be_bytes(chunk));
        }
        Some(pa_cvolume_avg_to_percent(sum, channels))
    }

    fn read_bool(&mut self) -> Option<bool> {
        match self.take_byte()? {
            PA_TAG_BOOLEAN_TRUE => Some(true),
            PA_TAG_BOOLEAN_FALSE => Some(false),
            _ => None,
        }
    }
}

fn push_pa_u32(buf: &mut Vec<u8>, v: u32) {
    buf.push(PA_TAG_U32);
    buf.extend_from_slice(&v.to_be_bytes());
}

fn push_pa_string(buf: &mut Vec<u8>, s: Option<&str>) {
    match s {
        Some(s) => {
            buf.push(PA_TAG_STRING);
            buf.extend_from_slice(s.as_bytes());
            buf.push(0);
        }
        None => buf.push(PA_TAG_STRING_NULL),
    }
}

fn push_pa_arbitrary(buf: &mut Vec<u8>, data: &[u8]) {
    buf.push(PA_TAG_ARBITRARY);
    buf.extend_from_slice(&(data.len() as u32).to_be_bytes());
    buf.extend_from_slice(data);
}

/// Parse `(muted, volume_percent)` from the body of a `PA_COMMAND_GET_SINK_INFO` reply payload
/// (after the leading `command` and `tag` fields).
pub fn parse_pa_sink_info_reply(body: &[u8]) -> Option<(bool, u32)> {
    let mut r = PaReader::new(body);
    let _idx = r.read_u32()?;
    let _name = r.read_string()?;
    let _desc = r.read_string()?;
    r.skip_sample_spec()?;
    r.skip_channel_map()?;
    let _owner_module = r.read_u32()?;
    let pct = r.read_cvolume_percent()?;
    let muted = r.read_bool()?;
    Some((muted, pct))
}

/// Parse `default_sink_name` from the body of a `PA_COMMAND_GET_SERVER_INFO` reply payload
/// (after the leading `command` and `tag` fields).
pub fn parse_pa_server_info_reply(body: &[u8]) -> Option<String> {
    let mut r = PaReader::new(body);
    let _pkg_name = r.read_string()?;
    let _pkg_ver = r.read_string()?;
    let _user_name = r.read_string()?;
    let _host_name = r.read_string()?;
    r.skip_sample_spec()?;
    r.read_string()?.map(str::to_string)
}

fn find_pulse_socket_path() -> Option<PathBuf> {
    if let Ok(server) = std::env::var("PULSE_SERVER") {
        let trimmed = server.trim();
        if let Some(rest) = trimmed.strip_prefix("unix:") {
            if !rest.is_empty() {
                return Some(PathBuf::from(rest));
            }
        } else if trimmed.starts_with('/') {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Ok(rt) = std::env::var("XDG_RUNTIME_DIR")
        && !rt.is_empty()
    {
        let p = PathBuf::from(rt).join("pulse/native");
        if p.exists() {
            return Some(p);
        }
    }
    if let Ok(meta) = fs::metadata("/proc/self") {
        let p = PathBuf::from(format!("/run/user/{}/pulse/native", meta.uid()));
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn load_pulse_cookie() -> [u8; 256] {
    let mut cookie = [0u8; 256];
    let try_read = |path: &Path, dst: &mut [u8; 256]| -> bool {
        let Ok(mut f) = File::open(path) else {
            return false;
        };
        f.read_exact(dst).is_ok()
    };

    if let Ok(p) = std::env::var("PULSE_COOKIE")
        && !p.is_empty()
        && try_read(Path::new(&p), &mut cookie)
    {
        return cookie;
    }
    if let Ok(cfg) = std::env::var("XDG_CONFIG_HOME")
        && !cfg.is_empty()
    {
        let p = PathBuf::from(cfg).join("pulse/cookie");
        if try_read(&p, &mut cookie) {
            return cookie;
        }
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        let h = PathBuf::from(home);
        if try_read(&h.join(".config/pulse/cookie"), &mut cookie) {
            return cookie;
        }
        if try_read(&h.join(".pulse-cookie"), &mut cookie) {
            return cookie;
        }
    }
    cookie
}

#[derive(Debug, Default)]
pub(super) struct PulseVolumeClient {
    stream: Option<UnixStream>,
    next_tag: u32,
    subscribed: bool,
    cached: Option<(bool, u32)>,
    tx_buf: Vec<u8>,
    rx_buf: Vec<u8>,
}

impl PulseVolumeClient {
    fn disconnect(&mut self) {
        self.stream = None;
        self.subscribed = false;
        self.cached = None;
    }

    fn connect(&mut self) -> bool {
        self.disconnect();
        let Some(sock_path) = find_pulse_socket_path() else {
            return false;
        };
        let Ok(stream) = UnixStream::connect(&sock_path) else {
            return false;
        };
        if stream.set_read_timeout(Some(PA_IO_TIMEOUT)).is_err()
            || stream.set_write_timeout(Some(PA_IO_TIMEOUT)).is_err()
        {
            return false;
        }
        self.stream = Some(stream);
        self.next_tag = 1;

        // 1. AUTH
        let cookie = load_pulse_cookie();
        let auth_tag = self.alloc_tag();
        self.tx_buf.clear();
        push_pa_u32(&mut self.tx_buf, PA_COMMAND_AUTH);
        push_pa_u32(&mut self.tx_buf, auth_tag);
        push_pa_u32(&mut self.tx_buf, PA_PROTOCOL_VERSION);
        push_pa_arbitrary(&mut self.tx_buf, &cookie);
        if self.send_and_recv_reply(auth_tag).ok() != Some(PA_COMMAND_REPLY) {
            self.disconnect();
            return false;
        }

        // 2. SET_CLIENT_NAME
        let name_tag = self.alloc_tag();
        self.tx_buf.clear();
        push_pa_u32(&mut self.tx_buf, PA_COMMAND_SET_CLIENT_NAME);
        push_pa_u32(&mut self.tx_buf, name_tag);
        self.tx_buf.push(PA_TAG_PROPLIST);
        push_pa_string(&mut self.tx_buf, Some("application.name"));
        let app_val = b"dwmbar\0";
        push_pa_u32(&mut self.tx_buf, app_val.len() as u32);
        push_pa_arbitrary(&mut self.tx_buf, app_val);
        self.tx_buf.push(PA_TAG_STRING_NULL);
        if self.send_and_recv_reply(name_tag).ok() != Some(PA_COMMAND_REPLY) {
            self.disconnect();
            return false;
        }

        // 3. SUBSCRIBE to sink & server events so steady-state ticks need zero IPC round-trips.
        let sub_tag = self.alloc_tag();
        self.tx_buf.clear();
        push_pa_u32(&mut self.tx_buf, PA_COMMAND_SUBSCRIBE);
        push_pa_u32(&mut self.tx_buf, sub_tag);
        push_pa_u32(
            &mut self.tx_buf,
            PA_SUBSCRIPTION_MASK_SINK | PA_SUBSCRIPTION_MASK_SERVER,
        );
        self.subscribed = self.send_and_recv_reply(sub_tag).ok() == Some(PA_COMMAND_REPLY);

        true
    }

    fn alloc_tag(&mut self) -> u32 {
        let t = self.next_tag;
        self.next_tag = self.next_tag.wrapping_add(1).max(1);
        t
    }

    fn send_packet(&mut self) -> io::Result<()> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "not connected"))?;
        let mut hdr = [0u8; PA_FRAME_HEADER_LEN];
        hdr[0..4].copy_from_slice(&(self.tx_buf.len() as u32).to_be_bytes());
        hdr[4..8].copy_from_slice(&PA_INVALID_INDEX.to_be_bytes());
        stream.write_all(&hdr)?;
        stream.write_all(&self.tx_buf)?;
        Ok(())
    }

    fn recv_packet(&mut self) -> io::Result<()> {
        let stream = self
            .stream
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "not connected"))?;
        let mut hdr = [0u8; PA_FRAME_HEADER_LEN];
        stream.read_exact(&mut hdr)?;
        let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
        if len > PA_MAX_PACKET_LEN {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "pulse packet too large",
            ));
        }
        self.rx_buf.resize(len, 0);
        stream.read_exact(&mut self.rx_buf)?;
        Ok(())
    }

    /// Send `self.tx_buf` and wait for the matching reply (`PA_COMMAND_REPLY` or `PA_COMMAND_ERROR`),
    /// discarding any interleaved unsolicited event packets.
    fn send_and_recv_reply(&mut self, expected_tag: u32) -> io::Result<u32> {
        self.send_packet()?;
        // Bound skipped unsolicited packets to avoid an infinite loop on a misbehaving server.
        for _ in 0..64 {
            self.recv_packet()?;
            let mut r = PaReader::new(&self.rx_buf);
            let Some(cmd) = r.read_u32() else {
                continue;
            };
            let Some(tag) = r.read_u32() else {
                continue;
            };
            if (cmd == PA_COMMAND_REPLY || cmd == PA_COMMAND_ERROR) && tag == expected_tag {
                return Ok(cmd);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "missing pulse reply",
        ))
    }

    /// Read exact bytes from a stream currently in non-blocking mode, temporarily falling back
    /// to blocking with `PA_IO_TIMEOUT` only if a partial frame hits `WouldBlock`.
    fn read_exact_from_nonblocking(stream: &mut UnixStream, mut dst: &mut [u8]) -> io::Result<()> {
        while !dst.is_empty() {
            match stream.read(dst) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "pulse stream eof",
                    ));
                }
                Ok(n) => dst = &mut dst[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    stream.set_nonblocking(false)?;
                    let _ = stream.set_read_timeout(Some(PA_IO_TIMEOUT));
                    let res = stream.read_exact(dst);
                    let _ = stream.set_nonblocking(true);
                    return res;
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Non-blockingly drain any queued subscription events.
    /// Sets non-blocking mode once around the drain loop instead of per-iteration syscall churn.
    fn drain_events(&mut self) -> Result<bool, ()> {
        let stream = self.stream.as_mut().ok_or(())?;
        stream.set_nonblocking(true).map_err(|_| ())?;

        let mut saw_event = false;
        let result = loop {
            let mut hdr = [0u8; PA_FRAME_HEADER_LEN];
            match stream.read(&mut hdr) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break Ok(saw_event),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) | Ok(0) => break Err(()),
                Ok(n) => {
                    saw_event = true;
                    if n < PA_FRAME_HEADER_LEN
                        && Self::read_exact_from_nonblocking(stream, &mut hdr[n..]).is_err()
                    {
                        break Err(());
                    }
                    let len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
                    if len > PA_MAX_PACKET_LEN {
                        break Err(());
                    }
                    self.rx_buf.resize(len, 0);
                    if Self::read_exact_from_nonblocking(stream, &mut self.rx_buf).is_err() {
                        break Err(());
                    }
                }
            }
        };

        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(PA_IO_TIMEOUT));
        result
    }

    fn query_sink_by_name(&mut self, sink_name: &str) -> io::Result<Option<(bool, u32)>> {
        let tag = self.alloc_tag();
        self.tx_buf.clear();
        push_pa_u32(&mut self.tx_buf, PA_COMMAND_GET_SINK_INFO);
        push_pa_u32(&mut self.tx_buf, tag);
        push_pa_u32(&mut self.tx_buf, PA_INVALID_INDEX);
        push_pa_string(&mut self.tx_buf, Some(sink_name));
        let cmd = self.send_and_recv_reply(tag)?;
        if cmd != PA_COMMAND_REPLY || self.rx_buf.len() < 10 {
            return Ok(None);
        }
        Ok(parse_pa_sink_info_reply(&self.rx_buf[10..]))
    }

    fn query_default_sink_once(&mut self) -> io::Result<Option<(bool, u32)>> {
        if let Some(res) = self.query_sink_by_name("@DEFAULT_SINK@")? {
            return Ok(Some(res));
        }
        // Fallback for older PulseAudio servers that don't support "@DEFAULT_SINK@" directly.
        let tag = self.alloc_tag();
        self.tx_buf.clear();
        push_pa_u32(&mut self.tx_buf, PA_COMMAND_GET_SERVER_INFO);
        push_pa_u32(&mut self.tx_buf, tag);
        let cmd = self.send_and_recv_reply(tag)?;
        if cmd != PA_COMMAND_REPLY || self.rx_buf.len() < 10 {
            return Ok(None);
        }
        let Some(default_sink) = parse_pa_server_info_reply(&self.rx_buf[10..]) else {
            return Ok(None);
        };
        self.query_sink_by_name(&default_sink)
    }

    pub(super) fn read_volume(&mut self) -> Option<(bool, u32)> {
        if self.stream.is_some() && self.subscribed && self.cached.is_some() {
            match self.drain_events() {
                Ok(false) => return self.cached,
                Ok(true) => {}
                Err(()) => self.disconnect(),
            }
        }

        for attempt in 0..2 {
            if self.stream.is_none() && !self.connect() {
                return None;
            }
            match self.query_default_sink_once() {
                Ok(Some(res)) => {
                    self.cached = Some(res);
                    return Some(res);
                }
                Ok(None) => {
                    self.cached = None;
                    return None;
                }
                Err(_) => {
                    self.disconnect();
                    if attempt == 1 {
                        return None;
                    }
                }
            }
        }
        None
    }
}
