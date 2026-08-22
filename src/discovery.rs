use crate::{ddc, edid};
use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum DiscoveryError {
    NotFound,
    Ambiguous(Vec<PathBuf>),
    Io(io::Error),
}

impl fmt::Display for DiscoveryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => write!(f, "AW3225QF not found"),
            Self::Ambiguous(paths) => write!(f, "multiple AW3225QF displays found: {paths:?}"),
            Self::Io(error) => write!(f, "discovery failed: {error}"),
        }
    }
}

impl std::error::Error for DiscoveryError {}

impl From<io::Error> for DiscoveryError {
    fn from(value: io::Error) -> Self {
        Self::Io(value)
    }
}

pub trait EdidReader {
    fn read(&mut self, device: &Path) -> io::Result<Vec<u8>>;
}

pub struct LinuxEdidReader;
impl EdidReader for LinuxEdidReader {
    fn read(&mut self, device: &Path) -> io::Result<Vec<u8>> {
        ddc::read_edid(device).map_err(io::Error::other)
    }
}

pub fn discover() -> Result<PathBuf, DiscoveryError> {
    discover_in(Path::new("/sys"), Path::new("/dev"), &mut LinuxEdidReader)
}

pub fn discover_in(
    sys: &Path,
    dev: &Path,
    reader: &mut dyn EdidReader,
) -> Result<PathBuf, DiscoveryError> {
    let drm = sys.join("class/drm");
    let mut connectors = Vec::new();
    for entry in read_dir_sorted(&drm)? {
        let path = entry.path();
        if !path.join("status").is_file()
            || fs::read_to_string(path.join("status"))?.trim() != "connected"
        {
            continue;
        }
        let Ok(bytes) = fs::read(path.join("edid")) else {
            continue;
        };
        if edid::is_target(&bytes) {
            connectors.push(path);
        }
    }
    if connectors.is_empty() {
        return Err(DiscoveryError::NotFound);
    }
    if connectors.len() > 1 {
        return Err(DiscoveryError::Ambiguous(connectors));
    }

    let connector = &connectors[0];
    let mut buses = BTreeSet::new();
    if let Some(bus) = bus_from_ddc_link(&connector.join("ddc")) {
        buses.insert(bus);
    }

    // NVIDIA often omits the connector ddc link. Restrict fallback probes to
    // adapters whose sysfs device is below the connector's owning PCI device.
    if buses.is_empty() {
        let connector_device =
            fs::canonicalize(connector.join("device")).unwrap_or_else(|_| connector.join("device"));
        // A connector's `device` link commonly resolves to `/drm/cardN`.
        // The card's own `device` link then identifies the actual PCI GPU.
        // If a driver already points directly at PCI, keep that path.
        let gpu = fs::canonicalize(connector_device.join("device")).unwrap_or(connector_device);
        let i2c_class = sys.join("class/i2c-dev");
        if let Ok(entries) = read_dir_sorted(&i2c_class) {
            for entry in entries {
                let adapter = entry.path();
                let adapter_device = fs::canonicalize(adapter.join("device"))
                    .unwrap_or_else(|_| adapter.join("device"));
                if adapter_device.starts_with(&gpu) || gpu.starts_with(&adapter_device) {
                    buses.insert(entry.file_name().to_string_lossy().into_owned());
                }
            }
        }
    }

    let mut matches = Vec::new();
    for bus in buses {
        let device = dev.join(&bus);
        // This is deliberately the first access to the candidate: only EDID
        // address 0x50 is opened before the exact identity is established.
        if reader
            .read(&device)
            .is_ok_and(|bytes| edid::is_target(&bytes))
        {
            matches.push(device);
        }
    }
    match matches.len() {
        0 => Err(DiscoveryError::NotFound),
        1 => Ok(matches.remove(0)),
        _ => Err(DiscoveryError::Ambiguous(matches)),
    }
}

fn bus_from_ddc_link(path: &Path) -> Option<String> {
    let resolved = fs::canonicalize(path).ok()?;
    resolved.ancestors().find_map(|part| {
        let name = part.file_name()?.to_str()?;
        name.strip_prefix("i2c-")?;
        Some(name.to_owned())
    })
}

fn read_dir_sorted(path: &Path) -> io::Result<Vec<fs::DirEntry>> {
    let mut entries: Vec<_> = fs::read_dir(path)?.collect::<Result<_, _>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edid::fixture;
    use std::collections::HashMap;
    use std::os::unix::fs::symlink;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct FakeReader {
        values: HashMap<PathBuf, Vec<u8>>,
        opened: Vec<PathBuf>,
    }
    impl EdidReader for FakeReader {
        fn read(&mut self, path: &Path) -> io::Result<Vec<u8>> {
            self.opened.push(path.to_owned());
            self.values
                .get(path)
                .cloned()
                .ok_or_else(|| io::Error::other("no EDID"))
        }
    }
    fn temp() -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "lumenbind-discovery-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }
    fn connector(root: &Path, name: &str, identity: Vec<u8>) -> PathBuf {
        let path = root.join("sys/class/drm").join(name);
        fs::create_dir_all(&path).unwrap();
        fs::write(path.join("status"), "connected\n").unwrap();
        fs::write(path.join("edid"), identity).unwrap();
        path
    }

    #[test]
    fn direct_link_opens_only_matching_bus() {
        let root = temp();
        let sys = root.join("sys");
        let dev = root.join("dev");
        fs::create_dir_all(&dev).unwrap();
        let adapter = sys.join("devices/pci/i2c-17");
        fs::create_dir_all(&adapter).unwrap();
        let conn = connector(&root, "card0-DP-1", fixture("DEL", 0xa246, "AW3225QF"));
        symlink(&adapter, conn.join("ddc")).unwrap();
        let path = dev.join("i2c-17");
        let mut reader = FakeReader {
            values: HashMap::from([(path.clone(), fixture("DEL", 0xa246, "AW3225QF"))]),
            opened: vec![],
        };
        assert_eq!(discover_in(&sys, &dev, &mut reader).unwrap(), path);
        assert_eq!(reader.opened.len(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn denon_is_probed_but_never_selected_in_nvidia_fallback() {
        let root = temp();
        let sys = root.join("sys");
        let dev = root.join("dev");
        fs::create_dir_all(&dev).unwrap();
        let gpu = sys.join("devices/pci0000/0000:01:00.0");
        fs::create_dir_all(&gpu).unwrap();
        let card = gpu.join("drm/card1");
        fs::create_dir_all(&card).unwrap();
        symlink(&gpu, card.join("device")).unwrap();
        let conn = connector(&root, "card1-DP-4", fixture("DEL", 0xa246, "AW3225QF"));
        symlink(&card, conn.join("device")).unwrap();
        for bus in [4, 9] {
            let class = sys.join(format!("class/i2c-dev/i2c-{bus}"));
            fs::create_dir_all(&class).unwrap();
            let actual = gpu.join(format!("i2c-{bus}"));
            fs::create_dir_all(&actual).unwrap();
            symlink(&actual, class.join("device")).unwrap();
        }
        let alienware = dev.join("i2c-9");
        let mut reader = FakeReader {
            values: HashMap::from([
                (dev.join("i2c-4"), fixture("DON", 1, "DENON-AVR")),
                (alienware.clone(), fixture("DEL", 0xa246, "AW3225QF")),
            ]),
            opened: vec![],
        };
        assert_eq!(discover_in(&sys, &dev, &mut reader).unwrap(), alienware);
        assert_eq!(reader.opened.len(), 2);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn fails_closed_for_ambiguous_connectors() {
        let root = temp();
        fs::create_dir_all(root.join("dev")).unwrap();
        connector(&root, "card0-DP-1", fixture("DEL", 0xa246, "AW3225QF"));
        connector(&root, "card0-DP-2", fixture("DEL", 0xa246, "AW3225QF"));
        let mut reader = FakeReader {
            values: HashMap::new(),
            opened: vec![],
        };
        assert!(matches!(
            discover_in(&root.join("sys"), &root.join("dev"), &mut reader),
            Err(DiscoveryError::Ambiguous(_))
        ));
        fs::remove_dir_all(root).unwrap();
    }
}
