use i2cdev::core::I2CDevice;
use i2cdev::linux::LinuxI2CDevice;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

const HOST_ADDRESS: u8 = 0x51;
const HOST_CHECKSUM_ADDRESS: u8 = 0x50;
const DISPLAY_ADDRESS: u8 = 0x6e;
const GET_VCP_REPLY: u8 = 0x02;
const BRIGHTNESS: u8 = 0x10;

#[derive(Debug)]
pub enum DdcError {
    Io(String),
    Malformed(&'static str),
    Monitor(u8),
}

impl fmt::Display for DdcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "I²C error: {error}"),
            Self::Malformed(error) => write!(f, "malformed DDC response: {error}"),
            Self::Monitor(code) => write!(f, "monitor rejected VCP request (code {code})"),
        }
    }
}

impl std::error::Error for DdcError {}

impl From<io::Error> for DdcError {
    fn from(value: io::Error) -> Self {
        Self::Io(value.to_string())
    }
}

pub trait Transport: Send {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()>;
    fn read_exact(&mut self, bytes: &mut [u8]) -> io::Result<()>;
}

pub struct LinuxTransport(LinuxI2CDevice);

impl LinuxTransport {
    pub fn open(path: &Path, address: u16) -> Result<Self, DdcError> {
        LinuxI2CDevice::new(path, address)
            .map(Self)
            .map_err(|error| DdcError::Io(error.to_string()))
    }
}

impl Transport for LinuxTransport {
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.write(bytes).map_err(io::Error::other)
    }
    fn read_exact(&mut self, bytes: &mut [u8]) -> io::Result<()> {
        self.0.read(bytes).map_err(io::Error::other)
    }
}

pub struct Monitor<T: Transport> {
    transport: T,
    response_delay: Duration,
}

impl<T: Transport> Monitor<T> {
    pub fn new(transport: T) -> Self {
        Self {
            transport,
            response_delay: Duration::from_millis(40),
        }
    }

    #[cfg(test)]
    pub fn with_delay(transport: T, response_delay: Duration) -> Self {
        Self {
            transport,
            response_delay,
        }
    }

    pub fn get_brightness(&mut self) -> Result<u8, DdcError> {
        let packet = get_vcp_packet();
        self.transport.write(&packet)?;
        thread::sleep(self.response_delay);
        let mut reply = [0u8; 11];
        self.transport.read_exact(&mut reply)?;
        parse_get_vcp_reply(&reply)
    }

    pub fn set_brightness(&mut self, value: u8) -> Result<(), DdcError> {
        self.transport.write(&set_vcp_packet(value))?;
        Ok(())
    }
}

pub type LinuxMonitor = Monitor<LinuxTransport>;

pub fn open_monitor(path: &Path) -> Result<LinuxMonitor, DdcError> {
    Ok(Monitor::new(LinuxTransport::open(path, 0x37)?))
}

pub fn read_edid(path: &Path) -> Result<Vec<u8>, DdcError> {
    let mut transport = LinuxTransport::open(path, 0x50)?;
    transport.write(&[0])?;
    let mut edid = vec![0u8; 128];
    transport.read_exact(&mut edid)?;
    Ok(edid)
}

pub fn bus_path(bus_name: &str) -> PathBuf {
    PathBuf::from("/dev").join(bus_name)
}

fn checksum(bytes: &[u8]) -> u8 {
    bytes
        .iter()
        .fold(DISPLAY_ADDRESS, |checksum, byte| checksum ^ byte)
}

pub fn get_vcp_packet() -> [u8; 5] {
    let mut packet = [HOST_ADDRESS, 0x82, 0x01, BRIGHTNESS, 0];
    packet[4] = checksum(&packet[..4]);
    packet
}

pub fn set_vcp_packet(value: u8) -> [u8; 7] {
    let mut packet = [HOST_ADDRESS, 0x84, 0x03, BRIGHTNESS, 0, value, 0];
    packet[6] = checksum(&packet[..6]);
    packet
}

pub fn parse_get_vcp_reply(reply: &[u8]) -> Result<u8, DdcError> {
    if reply.len() != 11 {
        return Err(DdcError::Malformed("wrong length"));
    }
    // Reply checksum includes the destination host address (0x50), while the
    // first response byte itself is the display source address (0x6e).
    if reply
        .iter()
        .fold(HOST_CHECKSUM_ADDRESS, |checksum, byte| checksum ^ byte)
        != 0
    {
        return Err(DdcError::Malformed("bad checksum"));
    }
    if reply[0] != DISPLAY_ADDRESS || reply[1] != 0x88 || reply[2] != GET_VCP_REPLY {
        return Err(DdcError::Malformed("unexpected header"));
    }
    if reply[3] != 0 {
        return Err(DdcError::Monitor(reply[3]));
    }
    if reply[4] != BRIGHTNESS {
        return Err(DdcError::Malformed("unexpected VCP code"));
    }
    let maximum = u16::from_be_bytes([reply[6], reply[7]]);
    let current = u16::from_be_bytes([reply[8], reply[9]]);
    if maximum == 0 || current > maximum {
        return Err(DdcError::Malformed("invalid value range"));
    }
    Ok(((u32::from(current) * 100 + u32::from(maximum) / 2) / u32::from(maximum)) as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn exact_packets() {
        assert_eq!(get_vcp_packet(), [0x51, 0x82, 0x01, 0x10, 0xac]);
        assert_eq!(set_vcp_packet(75), [0x51, 0x84, 0x03, 0x10, 0, 75, 0xe3]);
    }

    fn reply(current: u16) -> [u8; 11] {
        let mut bytes = [0x6e, 0x88, 0x02, 0, 0x10, 0, 0, 100, 0, current as u8, 0];
        bytes[10] = bytes[..10]
            .iter()
            .fold(HOST_CHECKSUM_ADDRESS, |sum, byte| sum ^ byte);
        bytes
    }

    #[test]
    fn validates_replies() {
        assert_eq!(parse_get_vcp_reply(&reply(42)).unwrap(), 42);
        let mut bad = reply(42);
        bad[10] ^= 1;
        assert!(matches!(
            parse_get_vcp_reply(&bad),
            Err(DdcError::Malformed("bad checksum"))
        ));
        let mut bad = reply(42);
        bad[4] = 0x12;
        bad[10] ^= 0x02;
        assert!(parse_get_vcp_reply(&bad).is_err());
        assert!(parse_get_vcp_reply(&[0; 2]).is_err());
    }

    struct Fake {
        writes: Vec<Vec<u8>>,
        reads: VecDeque<io::Result<Vec<u8>>>,
    }
    impl Transport for Fake {
        fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.writes.push(bytes.to_vec());
            Ok(())
        }
        fn read_exact(&mut self, bytes: &mut [u8]) -> io::Result<()> {
            let next = self.reads.pop_front().unwrap()?;
            bytes.copy_from_slice(&next);
            Ok(())
        }
    }

    #[test]
    fn monitor_propagates_io_error() {
        let fake = Fake {
            writes: vec![],
            reads: VecDeque::from([Err(io::Error::other("gone"))]),
        };
        let mut monitor = Monitor::with_delay(fake, Duration::ZERO);
        assert!(matches!(monitor.get_brightness(), Err(DdcError::Io(_))));
    }
}
