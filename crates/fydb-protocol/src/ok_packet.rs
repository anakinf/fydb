use fydb_common::{FydbError, Result};

use crate::StatusFlags;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OkPacket {
    pub affected_rows: u64,
    pub last_insert_id: u64,
    pub status_flags: StatusFlags,
    pub warnings: u16,
    pub info: String,
}

impl OkPacket {
    pub fn new(info: impl Into<String>) -> Self {
        Self {
            affected_rows: 0,
            last_insert_id: 0,
            status_flags: StatusFlags::AUTOCOMMIT,
            warnings: 0,
            info: info.into(),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(32 + self.info.len());
        payload.push(0x00);
        write_lenenc_int(&mut payload, self.affected_rows);
        write_lenenc_int(&mut payload, self.last_insert_id);
        payload.extend_from_slice(&self.status_flags.bits().to_le_bytes());
        payload.extend_from_slice(&self.warnings.to_le_bytes());
        // Encode info as lenenc string so clients with CLIENT_SESSION_TRACK
        // (MySQL 8.x, Navicat) parse it correctly. Old-style string<EOF>
        // clients read these bytes verbatim — only the display of the info
        // message is affected, not protocol correctness.
        write_lenenc_int(&mut payload, self.info.len() as u64);
        payload.extend_from_slice(self.info.as_bytes());
        payload
    }

    pub fn decode(payload: &[u8]) -> Result<Self> {
        if payload.is_empty() || payload[0] != 0x00 {
            return Err(FydbError::Protocol(
                "payload is not a valid OK packet".to_string(),
            ));
        }

        let mut cursor = 1_usize;
        let affected_rows = read_lenenc_int(payload, &mut cursor)?;
        let last_insert_id = read_lenenc_int(payload, &mut cursor)?;
        let status_flags = StatusFlags::from_bits_truncate(u16::from_le_bytes(read_array(
            payload,
            &mut cursor,
        )?));
        let warnings = u16::from_le_bytes(read_array(payload, &mut cursor)?);
        let info_len = read_lenenc_int(payload, &mut cursor)? as usize;
        let info_bytes = if cursor + info_len <= payload.len() {
            payload[cursor..cursor + info_len].to_vec()
        } else {
            payload[cursor..].to_vec()
        };
        let info = String::from_utf8(info_bytes)
            .map_err(|error| FydbError::Protocol(format!("invalid ok message: {error}")))?;

        Ok(Self {
            affected_rows,
            last_insert_id,
            status_flags,
            warnings,
            info,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EofPacket {
    pub warnings: u16,
    pub status_flags: StatusFlags,
}

impl EofPacket {
    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(5);
        payload.push(0xfe);
        payload.extend_from_slice(&self.warnings.to_le_bytes());
        payload.extend_from_slice(&self.status_flags.bits().to_le_bytes());
        payload
    }

    pub fn is_eof_payload(payload: &[u8]) -> bool {
        payload.len() < 9 && payload.first() == Some(&0xfe)
    }
}

fn read_lenenc_int(input: &[u8], cursor: &mut usize) -> Result<u64> {
    let first = read_u8(input, cursor)?;
    match first {
        0xfc => Ok(u16::from_le_bytes(read_array(input, cursor)?) as u64),
        0xfd => {
            let bytes = read_bytes(input, cursor, 3)?;
            Ok(u64::from(bytes[0]) | (u64::from(bytes[1]) << 8) | (u64::from(bytes[2]) << 16))
        }
        0xfe => Ok(u64::from_le_bytes(read_array(input, cursor)?)),
        value => Ok(u64::from(value)),
    }
}

fn write_lenenc_int(output: &mut Vec<u8>, value: u64) {
    match value {
        0..=250 => output.push(value as u8),
        251..=0xffff => {
            output.push(0xfc);
            output.extend_from_slice(&(value as u16).to_le_bytes());
        }
        0x1_0000..=0xff_ffff => {
            output.push(0xfd);
            output.push((value & 0xff) as u8);
            output.push(((value >> 8) & 0xff) as u8);
            output.push(((value >> 16) & 0xff) as u8);
        }
        _ => {
            output.push(0xfe);
            output.extend_from_slice(&value.to_le_bytes());
        }
    }
}

fn read_u8(input: &[u8], cursor: &mut usize) -> Result<u8> {
    if *cursor >= input.len() {
        return Err(FydbError::Protocol("unexpected end of input".to_string()));
    }

    let value = input[*cursor];
    *cursor += 1;
    Ok(value)
}

fn read_bytes(input: &[u8], cursor: &mut usize, len: usize) -> Result<Vec<u8>> {
    if *cursor + len > input.len() {
        return Err(FydbError::Protocol(format!(
            "unexpected end of input while reading {len} bytes"
        )));
    }

    let value = input[*cursor..*cursor + len].to_vec();
    *cursor += len;
    Ok(value)
}

fn read_array<const N: usize>(input: &[u8], cursor: &mut usize) -> Result<[u8; N]> {
    if *cursor + N > input.len() {
        return Err(FydbError::Protocol(format!(
            "unexpected end of input while reading {N} bytes"
        )));
    }

    let mut value = [0_u8; N];
    value.copy_from_slice(&input[*cursor..*cursor + N]);
    *cursor += N;
    Ok(value)
}

#[cfg(test)]
mod tests {
    use super::{EofPacket, OkPacket};
    use crate::StatusFlags;

    #[test]
    fn ok_packet_roundtrip_preserves_info() {
        let packet = OkPacket::new("ready");
        let decoded = OkPacket::decode(&packet.encode()).expect("ok packet should decode");
        assert_eq!(decoded.info, "ready");
    }

    #[test]
    fn eof_packet_uses_expected_header() {
        let payload = EofPacket {
            warnings: 0,
            status_flags: StatusFlags::AUTOCOMMIT,
        }
        .encode();
        assert!(EofPacket::is_eof_payload(&payload));
    }
}
