//! A small ALSA sequencer client spoken directly over `/dev/snd/seq`.
//!
//! The service needs only a handful of sequencer calls: name the client,
//! create two ports, subscribe to the box and to the system announcements,
//! list clients and ports, and read and write events (CC and SysEx). Doing
//! them with the kernel's ioctls keeps the programs static (no libasound) and
//! the event loop a single `poll`.
//!
//! The structures follow `include/uapi/sound/asequencer.h`; their sizes are
//! checked in the tests.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;

pub const CLIENT_SYSTEM: u8 = 0;
pub const PORT_SYSTEM_ANNOUNCE: u8 = 1;
pub const ADDRESS_SUBSCRIBERS: u8 = 254;
pub const QUEUE_DIRECT: u8 = 253;

pub const EV_NOTEON: u8 = 6;
pub const EV_NOTEOFF: u8 = 7;
pub const EV_CONTROLLER: u8 = 10;
pub const EV_CLIENT_START: u8 = 60;
pub const EV_CLIENT_EXIT: u8 = 61;
pub const EV_CLIENT_CHANGE: u8 = 62;
pub const EV_PORT_START: u8 = 63;
pub const EV_PORT_EXIT: u8 = 64;
pub const EV_PORT_CHANGE: u8 = 65;
pub const EV_SYSEX: u8 = 130;

const FLAG_LENGTH_VARIABLE: u8 = 1 << 2;
const FLAG_LENGTH_MASK: u8 = 3 << 2;

pub const CAP_READ: u32 = 1 << 0;
pub const CAP_WRITE: u32 = 1 << 1;
pub const CAP_DUPLEX: u32 = 1 << 4;
pub const CAP_SUBS_READ: u32 = 1 << 5;
pub const CAP_SUBS_WRITE: u32 = 1 << 6;
pub const CAP_NO_EXPORT: u32 = 1 << 7;

pub const TYPE_MIDI_GENERIC: u32 = 1 << 1;
pub const TYPE_HARDWARE: u32 = 1 << 16;
pub const TYPE_SOFTWARE: u32 = 1 << 17;
pub const TYPE_PORT: u32 = 1 << 19;
pub const TYPE_APPLICATION: u32 = 1 << 20;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Addr {
    pub client: u8,
    pub port: u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ClientInfo {
    client: i32,
    kind: i32,
    name: [u8; 64],
    filter: u32,
    multicast_filter: [u8; 8],
    event_filter: [u8; 32],
    num_ports: i32,
    event_lost: i32,
    card: i32,
    pid: i32,
    reserved: [u8; 56],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PortInfo {
    addr: Addr,
    name: [u8; 64],
    capability: u32,
    kind: u32,
    midi_channels: i32,
    midi_voices: i32,
    synth_voices: i32,
    read_use: i32,
    write_use: i32,
    kernel: usize,
    flags: u32,
    time_queue: u8,
    reserved: [u8; 59],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PortSubscribe {
    sender: Addr,
    dest: Addr,
    voices: u32,
    flags: u32,
    queue: u8,
    pad: [u8; 3],
    reserved: [u8; 64],
}

/// The fixed part of every sequencer event (28 bytes).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct RawEvent {
    kind: u8,
    flags: u8,
    tag: i8,
    queue: u8,
    time: [u32; 2],
    source: Addr,
    dest: Addr,
    data: [u8; 12],
}

const EVENT_SIZE: usize = std::mem::size_of::<RawEvent>();

const fn ioc(dir: u32, nr: u32, size: usize) -> libc::c_ulong {
    ((dir << 30) | ((size as u32) << 16) | ((b'S' as u32) << 8) | nr) as libc::c_ulong
}
const IOC_W: u32 = 1;
const IOC_R: u32 = 2;
const IOC_RW: u32 = 3;
const IOCTL_CLIENT_ID: libc::c_ulong = ioc(IOC_R, 0x01, 4);
const IOCTL_GET_CLIENT_INFO: libc::c_ulong = ioc(IOC_RW, 0x10, std::mem::size_of::<ClientInfo>());
const IOCTL_SET_CLIENT_INFO: libc::c_ulong = ioc(IOC_W, 0x11, std::mem::size_of::<ClientInfo>());
const IOCTL_CREATE_PORT: libc::c_ulong = ioc(IOC_RW, 0x20, std::mem::size_of::<PortInfo>());
const IOCTL_SUBSCRIBE_PORT: libc::c_ulong = ioc(IOC_W, 0x30, std::mem::size_of::<PortSubscribe>());
const IOCTL_UNSUBSCRIBE_PORT: libc::c_ulong =
    ioc(IOC_W, 0x31, std::mem::size_of::<PortSubscribe>());
const IOCTL_QUERY_NEXT_CLIENT: libc::c_ulong = ioc(IOC_RW, 0x51, std::mem::size_of::<ClientInfo>());
const IOCTL_QUERY_NEXT_PORT: libc::c_ulong = ioc(IOC_RW, 0x52, std::mem::size_of::<PortInfo>());

fn zeroed<T: Copy>() -> T {
    // SAFETY: only used for the plain C structures above, for which all-zero
    // bytes are a valid value.
    unsafe { std::mem::zeroed() }
}

fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).into_owned()
}

fn set_cstr(dst: &mut [u8], s: &str) {
    dst.fill(0);
    let n = s.len().min(dst.len() - 1);
    dst[..n].copy_from_slice(&s.as_bytes()[..n]);
}

/// A client as the sequencer lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientDesc {
    pub client: u8,
    pub name: String,
    /// The sound card of a kernel client, -1 for programs.
    pub card: i32,
}

/// A port as the sequencer lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PortDesc {
    pub addr: Addr,
    pub name: String,
    pub capability: u32,
}

/// One event we care about.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// A controller change: channel 0-15, controller, value.
    Cc {
        source: Addr,
        channel: u8,
        cc: u8,
        value: u8,
    },
    /// Note on (velocity 0 counts as off) and off, for boxes set to notes.
    Note {
        source: Addr,
        channel: u8,
        note: u8,
        velocity: u8,
    },
    /// A piece of System Exclusive data (a long message may come in pieces).
    Sysex {
        source: Addr,
        data: Vec<u8>,
    },
    /// A client or port came or went: look at the device list again.
    Topology,
    Other,
}

pub struct Seq {
    file: File,
    client: u8,
    rbuf: Vec<u8>,
    rlen: usize,
}

impl Seq {
    /// Opens the sequencer (non-blocking) and names the client.
    pub fn open(name: &str) -> io::Result<Seq> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open("/dev/snd/seq")?;
        let mut id: libc::c_int = 0;
        ioctl(file.as_raw_fd(), IOCTL_CLIENT_ID, &mut id)?;
        let mut seq = Seq {
            file,
            client: id as u8,
            rbuf: vec![0; 16 * 1024],
            rlen: 0,
        };
        seq.set_name(name)?;
        Ok(seq)
    }

    pub fn client(&self) -> u8 {
        self.client
    }

    pub fn fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }

    fn set_name(&mut self, name: &str) -> io::Result<()> {
        let mut info: ClientInfo = zeroed();
        info.client = i32::from(self.client);
        ioctl(self.fd(), IOCTL_GET_CLIENT_INFO, &mut info)?;
        set_cstr(&mut info.name, name);
        ioctl(self.fd(), IOCTL_SET_CLIENT_INFO, &mut info)
    }

    /// Creates a port and returns its number.
    pub fn create_port(&mut self, name: &str, capability: u32, kind: u32) -> io::Result<u8> {
        let mut info: PortInfo = zeroed();
        info.addr = Addr {
            client: self.client,
            port: 0,
        };
        set_cstr(&mut info.name, name);
        info.capability = capability;
        info.kind = kind;
        info.midi_channels = 16;
        ioctl(self.fd(), IOCTL_CREATE_PORT, &mut info)?;
        Ok(info.addr.port)
    }

    pub fn subscribe(&mut self, sender: Addr, dest: Addr) -> io::Result<()> {
        let mut sub: PortSubscribe = zeroed();
        sub.sender = sender;
        sub.dest = dest;
        match ioctl(self.fd(), IOCTL_SUBSCRIBE_PORT, &mut sub) {
            // Already connected (EBUSY) is fine.
            Err(e) if e.raw_os_error() == Some(libc::EBUSY) => Ok(()),
            r => r,
        }
    }

    pub fn unsubscribe(&mut self, sender: Addr, dest: Addr) -> io::Result<()> {
        let mut sub: PortSubscribe = zeroed();
        sub.sender = sender;
        sub.dest = dest;
        ioctl(self.fd(), IOCTL_UNSUBSCRIBE_PORT, &mut sub)
    }

    /// Every client except this one.
    pub fn clients(&self) -> Vec<ClientDesc> {
        let mut out = Vec::new();
        let mut info: ClientInfo = zeroed();
        info.client = -1;
        while ioctl(self.fd(), IOCTL_QUERY_NEXT_CLIENT, &mut info).is_ok() {
            if info.client != i32::from(self.client) {
                out.push(ClientDesc {
                    client: info.client as u8,
                    name: cstr(&info.name),
                    card: info.card,
                });
            }
        }
        out
    }

    pub fn ports(&self, client: u8) -> Vec<PortDesc> {
        let mut out = Vec::new();
        let mut info: PortInfo = zeroed();
        info.addr = Addr { client, port: 255 };
        // The kernel takes the port as a signed number: 255 here is -1, the
        // start of the list.
        while ioctl(self.fd(), IOCTL_QUERY_NEXT_PORT, &mut info).is_ok() {
            out.push(PortDesc {
                addr: info.addr,
                name: cstr(&info.name),
                capability: info.capability,
            });
        }
        out
    }

    fn write_raw(&mut self, bytes: &[u8]) -> io::Result<()> {
        // The sequencer takes whole events; a full output pool answers
        // EAGAIN, which only a flood could cause: wait a moment once.
        match self.file.write(bytes) {
            Ok(_) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(2));
                self.file.write(bytes).map(|_| ())
            }
            Err(e) => Err(e),
        }
    }

    /// Sends a controller change from `port` to `dest` (or to everyone
    /// subscribed to `port` with `dest = None`).
    pub fn send_cc(
        &mut self,
        port: u8,
        dest: Option<Addr>,
        channel: u8,
        cc: u8,
        value: u8,
    ) -> io::Result<()> {
        let mut ev = self.event(port, dest, EV_CONTROLLER);
        ev.data[0] = channel & 15;
        ev.data[4..8].copy_from_slice(&u32::from(cc & 127).to_ne_bytes());
        ev.data[8..12].copy_from_slice(&i32::from(value & 127).to_ne_bytes());
        self.write_raw(as_bytes(&ev))
    }

    /// Sends a whole SysEx message (F0 ... F7).
    pub fn send_sysex(&mut self, port: u8, dest: Option<Addr>, msg: &[u8]) -> io::Result<()> {
        let mut ev = self.event(port, dest, EV_SYSEX);
        ev.flags = FLAG_LENGTH_VARIABLE;
        ev.data[0..4].copy_from_slice(&(msg.len() as u32).to_ne_bytes());
        let mut buf = Vec::with_capacity(EVENT_SIZE + msg.len());
        buf.extend_from_slice(as_bytes(&ev));
        buf.extend_from_slice(msg);
        self.write_raw(&buf)
    }

    fn event(&self, port: u8, dest: Option<Addr>, kind: u8) -> RawEvent {
        RawEvent {
            kind,
            flags: 0,
            tag: 0,
            queue: QUEUE_DIRECT,
            time: [0, 0],
            source: Addr {
                client: self.client,
                port,
            },
            dest: dest.unwrap_or(Addr {
                client: ADDRESS_SUBSCRIBERS,
                port: 0,
            }),
            data: [0; 12],
        }
    }

    /// Reads every event that is waiting (non-blocking).
    pub fn read_events(&mut self) -> io::Result<Vec<Event>> {
        let mut out = Vec::new();
        loop {
            if self.rlen == self.rbuf.len() {
                // A SysEx bigger than the buffer: grow.
                let n = self.rbuf.len() * 2;
                self.rbuf.resize(n, 0);
            }
            match self.file.read(&mut self.rbuf[self.rlen..]) {
                Ok(0) => break,
                Ok(n) => self.rlen += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.raw_os_error() == Some(libc::ENOSPC) => {
                    // The input pool overflowed: events were lost.
                    continue;
                }
                Err(e) => return Err(e),
            }
            let used = parse_events(&self.rbuf[..self.rlen], &mut out);
            self.rbuf.copy_within(used..self.rlen, 0);
            self.rlen -= used;
        }
        Ok(out)
    }
}

fn as_bytes(ev: &RawEvent) -> &[u8] {
    // SAFETY: RawEvent is a plain repr(C) struct without padding.
    unsafe { std::slice::from_raw_parts((ev as *const RawEvent).cast::<u8>(), EVENT_SIZE) }
}

fn ioctl<T>(fd: RawFd, req: libc::c_ulong, arg: &mut T) -> io::Result<()> {
    // SAFETY: the request numbers above encode the size of T.
    let r = unsafe { libc::ioctl(fd, req as _, arg as *mut T) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Parses whole events from `buf`, returns how many bytes were used.
pub(crate) fn parse_events(buf: &[u8], out: &mut Vec<Event>) -> usize {
    let mut at = 0;
    while buf.len() - at >= EVENT_SIZE {
        let head = &buf[at..at + EVENT_SIZE];
        let kind = head[0];
        let flags = head[1];
        let source = Addr {
            client: head[12],
            port: head[13],
        };
        let data = &head[16..28];
        let mut len = EVENT_SIZE;
        let mut payload: &[u8] = &[];
        if flags & FLAG_LENGTH_MASK == FLAG_LENGTH_VARIABLE {
            let ext = u32::from_ne_bytes([data[0], data[1], data[2], data[3]]) & 0x0fff_ffff;
            let ext = ext as usize;
            if buf.len() - at < EVENT_SIZE + ext {
                break;
            }
            // The kernel pads the data to a whole number of events.
            let padded = ext.div_ceil(EVENT_SIZE) * EVENT_SIZE;
            if buf.len() - at < EVENT_SIZE + padded {
                break;
            }
            payload = &buf[at + EVENT_SIZE..at + EVENT_SIZE + ext];
            len += padded;
        }
        let u32_at =
            |i: usize| u32::from_ne_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
        out.push(match kind {
            EV_CONTROLLER => Event::Cc {
                source,
                channel: data[0] & 15,
                cc: (u32_at(4) & 127) as u8,
                value: (u32_at(8) as i32).clamp(0, 127) as u8,
            },
            EV_NOTEON | EV_NOTEOFF => Event::Note {
                source,
                channel: data[0] & 15,
                note: data[1] & 127,
                velocity: if kind == EV_NOTEOFF { 0 } else { data[2] & 127 },
            },
            EV_SYSEX => Event::Sysex {
                source,
                data: payload.to_vec(),
            },
            EV_CLIENT_START | EV_CLIENT_EXIT | EV_CLIENT_CHANGE | EV_PORT_START | EV_PORT_EXIT
            | EV_PORT_CHANGE => Event::Topology,
            _ => Event::Other,
        });
        at += len;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structure_sizes_match_the_kernel() {
        assert_eq!(std::mem::size_of::<ClientInfo>(), 188);
        assert_eq!(std::mem::size_of::<PortInfo>(), 168);
        assert_eq!(std::mem::size_of::<PortSubscribe>(), 80);
        assert_eq!(EVENT_SIZE, 28);
        assert_eq!(IOCTL_CLIENT_ID, 0x8004_5301);
        assert_eq!(IOCTL_CREATE_PORT, 0xc0a8_5320);
        assert_eq!(IOCTL_QUERY_NEXT_CLIENT, 0xc0bc_5351);
        assert_eq!(IOCTL_SUBSCRIBE_PORT, 0x4050_5330);
    }

    fn cc_bytes(ch: u8, cc: u32, v: i32) -> Vec<u8> {
        let mut ev = RawEvent {
            kind: EV_CONTROLLER,
            source: Addr {
                client: 20,
                port: 0,
            },
            ..Default::default()
        };
        ev.data[0] = ch;
        ev.data[4..8].copy_from_slice(&cc.to_ne_bytes());
        ev.data[8..12].copy_from_slice(&v.to_ne_bytes());
        as_bytes(&ev).to_vec()
    }

    #[test]
    fn parses_cc_and_split_sysex() {
        let mut buf = cc_bytes(0, 7, 100);
        let mut ev = RawEvent {
            kind: EV_SYSEX,
            flags: FLAG_LENGTH_VARIABLE,
            ..Default::default()
        };
        ev.data[0..4].copy_from_slice(&3u32.to_ne_bytes());
        buf.extend_from_slice(as_bytes(&ev));
        buf.extend_from_slice(&[0xF0, 0x42, 0xF7]);
        buf.extend_from_slice(&[0; 25]); // padding to a whole event
        buf.extend_from_slice(&cc_bytes(0, 8, 1)[..10]); // a partial event
        let mut out = Vec::new();
        let used = parse_events(&buf, &mut out);
        assert_eq!(used, 28 + 28 + 28);
        assert_eq!(
            out[0],
            Event::Cc {
                source: Addr {
                    client: 20,
                    port: 0
                },
                channel: 0,
                cc: 7,
                value: 100
            }
        );
        assert!(matches!(&out[1], Event::Sysex { data, .. } if data == &[0xF0, 0x42, 0xF7]));
        assert_eq!(out.len(), 2);
    }
}
