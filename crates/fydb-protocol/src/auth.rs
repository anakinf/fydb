use fydb_common::{FydbError, Result};
use sha1::{Digest, Sha1};

use crate::CapabilityFlags;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeResponse41 {
    pub capabilities: CapabilityFlags,
    pub max_packet_size: u32,
    pub character_set: u8,
    pub username: String,
    pub auth_response: Vec<u8>,
    pub database: Option<String>,
    pub auth_plugin_name: Option<String>,
}

impl HandshakeResponse41 {
    pub fn bootstrap(
        username: impl Into<String>,
        password: impl AsRef<str>,
        database: Option<String>,
        auth_plugin_data: &[u8],
    ) -> Self {
        let mut capabilities = CapabilityFlags::LONG_PASSWORD
            | CapabilityFlags::PROTOCOL_41
            | CapabilityFlags::TRANSACTIONS
            | CapabilityFlags::SECURE_CONNECTION
            | CapabilityFlags::PLUGIN_AUTH;

        if database.is_some() {
            capabilities |= CapabilityFlags::CONNECT_WITH_DB;
        }

        Self {
            capabilities,
            max_packet_size: 16 * 1024 * 1024,
            character_set: 45,
            username: username.into(),
            auth_response: mysql_native_password_response(password.as_ref(), auth_plugin_data),
            database,
            auth_plugin_name: Some("mysql_native_password".to_string()),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(128);
        payload.extend_from_slice(&self.capabilities.bits().to_le_bytes());
        payload.extend_from_slice(&self.max_packet_size.to_le_bytes());
        payload.push(self.character_set);
        payload.extend_from_slice(&[0_u8; 23]);
        payload.extend_from_slice(self.username.as_bytes());
        payload.push(0);

        if self
            .capabilities
            .contains(CapabilityFlags::PLUGIN_AUTH_LENENC_CLIENT_DATA)
        {
            write_lenenc_int(&mut payload, self.auth_response.len() as u64);
            payload.extend_from_slice(&self.auth_response);
        } else if self.capabilities.contains(CapabilityFlags::SECURE_CONNECTION) {
            payload.push(self.auth_response.len().min(u8::MAX as usize) as u8);
            payload.extend_from_slice(&self.auth_response);
        } else {
            payload.extend_from_slice(&self.auth_response);
            payload.push(0);
        }

        if let Some(database) = &self.database {
            payload.extend_from_slice(database.as_bytes());
            payload.push(0);
        }

        if let Some(auth_plugin_name) = &self.auth_plugin_name {
            payload.extend_from_slice(auth_plugin_name.as_bytes());
            payload.push(0);
        }

        payload
    }

    pub fn decode(input: &[u8]) -> Result<Self> {
        let mut cursor = 0_usize;
        let capabilities = CapabilityFlags::from_bits_truncate(u32::from_le_bytes(read_array(
            input,
            &mut cursor,
        )?));
        let max_packet_size = u32::from_le_bytes(read_array(input, &mut cursor)?);
        let character_set = read_u8(input, &mut cursor)?;
        skip_bytes(input, &mut cursor, 23)?;
        let username = read_null_terminated_string(input, &mut cursor)?;

        let auth_response = if capabilities.contains(CapabilityFlags::PLUGIN_AUTH_LENENC_CLIENT_DATA) {
            let len = read_lenenc_int(input, &mut cursor)? as usize;
            read_bytes(input, &mut cursor, len)?
        } else if capabilities.contains(CapabilityFlags::SECURE_CONNECTION) {
            let len = read_u8(input, &mut cursor)? as usize;
            read_bytes(input, &mut cursor, len)?
        } else {
            read_null_terminated_bytes(input, &mut cursor)?
        };

        let database = if capabilities.contains(CapabilityFlags::CONNECT_WITH_DB) {
            read_optional_null_terminated_string(input, &mut cursor)?
        } else {
            None
        };

        let auth_plugin_name = if capabilities.contains(CapabilityFlags::PLUGIN_AUTH) {
            read_optional_null_terminated_string(input, &mut cursor)?
        } else {
            None
        };

        Ok(Self {
            capabilities,
            max_packet_size,
            character_set,
            username,
            auth_response,
            database,
            auth_plugin_name,
        })
    }
}

pub fn mysql_native_password_response(password: &str, auth_plugin_data: &[u8]) -> Vec<u8> {
    if password.is_empty() {
        return Vec::new();
    }

    let stage1 = sha1_bytes(password.as_bytes());
    let stage2 = sha1_bytes(&stage1);

    let mut stage3_input = Vec::with_capacity(auth_plugin_data.len() + stage2.len());
    stage3_input.extend_from_slice(auth_plugin_data);
    stage3_input.extend_from_slice(&stage2);
    let stage3 = sha1_bytes(&stage3_input);

    stage1
        .iter()
        .zip(stage3.iter())
        .map(|(left, right)| left ^ right)
        .collect()
}

fn sha1_bytes(input: &[u8]) -> Vec<u8> {
    let mut hasher = Sha1::new();
    hasher.update(input);
    hasher.finalize().to_vec()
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

fn skip_bytes(input: &[u8], cursor: &mut usize, len: usize) -> Result<()> {
    if *cursor + len > input.len() {
        return Err(FydbError::Protocol(format!(
            "unexpected end of input while skipping {len} bytes"
        )));
    }

    *cursor += len;
    Ok(())
}

fn read_null_terminated_string(input: &[u8], cursor: &mut usize) -> Result<String> {
    let bytes = read_null_terminated_bytes(input, cursor)?;
    String::from_utf8(bytes)
        .map_err(|error| FydbError::Protocol(format!("invalid utf8 string: {error}")))
}

fn read_optional_null_terminated_string(input: &[u8], cursor: &mut usize) -> Result<Option<String>> {
    if *cursor >= input.len() {
        return Ok(None);
    }

    let start = *cursor;
    let Some(offset) = input[start..].iter().position(|byte| *byte == 0) else {
        return Ok(None);
    };

    let end = start + offset;
    let value = String::from_utf8(input[start..end].to_vec())
        .map_err(|error| FydbError::Protocol(format!("invalid utf8 string: {error}")))?;
    *cursor = end + 1;
    Ok(Some(value))
}

fn read_null_terminated_bytes(input: &[u8], cursor: &mut usize) -> Result<Vec<u8>> {
    let start = *cursor;
    let Some(offset) = input[start..].iter().position(|byte| *byte == 0) else {
        return Err(FydbError::Protocol(
            "null-terminated value is missing terminator".to_string(),
        ));
    };

    let end = start + offset;
    let value = input[start..end].to_vec();
    *cursor = end + 1;
    Ok(value)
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

#[cfg(test)]
mod tests {
    use super::{HandshakeResponse41, mysql_native_password_response};
    use crate::CapabilityFlags;

    #[test]
    fn handshake_response_roundtrip_preserves_username_and_database() {
        let response = HandshakeResponse41::bootstrap(
            "root",
            "root",
            Some("system".to_string()),
            b"0123456789abcdefghij",
        );
        let encoded = response.encode();
        let decoded = HandshakeResponse41::decode(&encoded).expect("response should decode");

        assert_eq!(decoded.username, "root");
        assert_eq!(decoded.database.as_deref(), Some("system"));
        assert!(decoded.capabilities.contains(CapabilityFlags::PROTOCOL_41));
    }

    #[test]
    fn mysql_native_password_response_is_stable_for_known_input() {
        let token = mysql_native_password_response("root", b"0123456789abcdefghij");
        assert_eq!(token.len(), 20);
    }
}
