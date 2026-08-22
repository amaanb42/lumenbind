use std::fmt;

const EDID_HEADER: [u8; 8] = [0x00, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x00];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdidIdentity {
    pub manufacturer: String,
    pub product: u16,
    pub model: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EdidError {
    Truncated,
    BadHeader,
    BadChecksum,
    BadManufacturer,
}

impl fmt::Display for EdidError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}",
            match self {
                Self::Truncated => "truncated EDID",
                Self::BadHeader => "invalid EDID header",
                Self::BadChecksum => "invalid EDID checksum",
                Self::BadManufacturer => "invalid EDID manufacturer code",
            }
        )
    }
}

impl std::error::Error for EdidError {}

pub fn parse(bytes: &[u8]) -> Result<EdidIdentity, EdidError> {
    if bytes.len() < 128 {
        return Err(EdidError::Truncated);
    }
    let block = &bytes[..128];
    if block[..8] != EDID_HEADER {
        return Err(EdidError::BadHeader);
    }
    if block.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)) != 0 {
        return Err(EdidError::BadChecksum);
    }
    let raw = u16::from_be_bytes([block[8], block[9]]);
    let mut manufacturer = String::with_capacity(3);
    for shift in [10, 5, 0] {
        let letter = ((raw >> shift) & 0x1f) as u8;
        if !(1..=26).contains(&letter) {
            return Err(EdidError::BadManufacturer);
        }
        manufacturer.push((b'A' + letter - 1) as char);
    }
    let product = u16::from_le_bytes([block[10], block[11]]);
    let model = (54..126).step_by(18).find_map(|offset| {
        let descriptor = &block[offset..offset + 18];
        (descriptor[..5] == [0, 0, 0, 0xfc, 0]).then(|| {
            String::from_utf8_lossy(&descriptor[5..18])
                .trim_matches(|c: char| c == '\0' || c == '\n' || c == '\r' || c == ' ')
                .to_owned()
        })
    });
    Ok(EdidIdentity {
        manufacturer,
        product,
        model,
    })
}

pub fn is_target(bytes: &[u8]) -> bool {
    matches!(parse(bytes), Ok(EdidIdentity { manufacturer, product: 0xa246, model: Some(model) }) if manufacturer == "DEL" && model == "AW3225QF")
}

#[cfg(test)]
pub(crate) fn fixture(manufacturer: &str, product: u16, model: &str) -> Vec<u8> {
    let mut edid = vec![0u8; 128];
    edid[..8].copy_from_slice(&EDID_HEADER);
    let letters: Vec<u16> = manufacturer
        .bytes()
        .map(|b| (b - b'A' + 1) as u16)
        .collect();
    let encoded = (letters[0] << 10) | (letters[1] << 5) | letters[2];
    edid[8..10].copy_from_slice(&encoded.to_be_bytes());
    edid[10..12].copy_from_slice(&product.to_le_bytes());
    edid[54..59].copy_from_slice(&[0, 0, 0, 0xfc, 0]);
    let model_bytes = model.as_bytes();
    edid[59..59 + model_bytes.len().min(13)]
        .copy_from_slice(&model_bytes[..model_bytes.len().min(13)]);
    let sum = edid[..127].iter().fold(0u8, |sum, b| sum.wrapping_add(*b));
    edid[127] = 0u8.wrapping_sub(sum);
    edid
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_aw3225qf() {
        let edid = fixture("DEL", 0xa246, "AW3225QF");
        assert!(is_target(&edid));
        assert_eq!(parse(&edid).unwrap().model.as_deref(), Some("AW3225QF"));
    }

    #[test]
    fn rejects_wrong_identity() {
        assert!(!is_target(&fixture("DON", 0xa246, "AW3225QF")));
        assert!(!is_target(&fixture("DEL", 0x1234, "AW3225QF")));
        assert!(!is_target(&fixture("DEL", 0xa246, "AW3423DWF")));
    }

    #[test]
    fn rejects_truncation_header_and_checksum() {
        assert_eq!(parse(&[0; 12]), Err(EdidError::Truncated));
        let mut edid = fixture("DEL", 0xa246, "AW3225QF");
        edid[0] = 1;
        assert_eq!(parse(&edid), Err(EdidError::BadHeader));
        let mut edid = fixture("DEL", 0xa246, "AW3225QF");
        edid[20] = 1;
        assert_eq!(parse(&edid), Err(EdidError::BadChecksum));
    }
}
