use bitflags::bitflags;
use fydb_common::{FydbError, Result};

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct CapabilityFlags: u32 {
        const LONG_PASSWORD = 0x0000_0001;
        const LONG_FLAG = 0x0000_0004;
        const CONNECT_WITH_DB = 0x0000_0008;
        const PROTOCOL_41 = 0x0000_0200;
        const TRANSACTIONS = 0x0000_2000;
        const SECURE_CONNECTION = 0x0000_8000;
        const MULTI_STATEMENTS = 0x0001_0000;
        const MULTI_RESULTS = 0x0002_0000;
        const PLUGIN_AUTH = 0x0008_0000;
        const CONNECT_ATTRS = 0x0010_0000;
        const PLUGIN_AUTH_LENENC_CLIENT_DATA = 0x0020_0000;
        const SESSION_TRACK = 0x0080_0000;
        const DEPRECATE_EOF = 0x0100_0000;
    }
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct StatusFlags: u16 {
        const IN_TRANS = 0x0001;
        const AUTOCOMMIT = 0x0002;
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandshakeV10 {
    pub protocol_version: u8,
    pub server_version: String,
    pub connection_id: u32,
    pub auth_plugin_data: Vec<u8>,
    pub capability_flags: CapabilityFlags,
    pub character_set: u8,
    pub status_flags: StatusFlags,
    pub auth_plugin_name: String,
}

impl HandshakeV10 {
    pub fn new(server_version: impl Into<String>) -> Self {
        let auth_plugin_data: [u8; 20] = rand::random();
        let connection_id = u32::from_le_bytes(rand::random());

        Self {
            protocol_version: 10,
            server_version: server_version.into(),
            connection_id,
            auth_plugin_data: auth_plugin_data.to_vec(),
            capability_flags: CapabilityFlags::default_capabilities(),
            character_set: 45,
            status_flags: StatusFlags::AUTOCOMMIT,
            auth_plugin_name: "mysql_native_password".to_string(),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(128);
        let capabilities = self.capability_flags.bits();
        let plugin_data_len = (self.auth_plugin_data.len() + 1).min(u8::MAX as usize) as u8;

        payload.push(self.protocol_version);
        payload.extend_from_slice(self.server_version.as_bytes());
        payload.push(0);
        payload.extend_from_slice(&self.connection_id.to_le_bytes());
        payload.extend_from_slice(&self.auth_plugin_data[..8]);
        payload.push(0);
        payload.extend_from_slice(&(capabilities as u16).to_le_bytes());
        payload.push(self.character_set);
        payload.extend_from_slice(&self.status_flags.bits().to_le_bytes());
        payload.extend_from_slice(&((capabilities >> 16) as u16).to_le_bytes());
        payload.push(plugin_data_len);
        payload.extend_from_slice(&[0_u8; 10]);

        let mut second_part = self.auth_plugin_data[8..].to_vec();
        second_part.resize(second_part.len().max(13), 0);
        payload.extend_from_slice(&second_part);
        payload.extend_from_slice(self.auth_plugin_name.as_bytes());
        payload.push(0);

        payload
    }

    pub fn decode(input: &[u8]) -> Result<Self> {
        let mut cursor = 0_usize;
        let protocol_version = read_u8(input, &mut cursor)?;

        if protocol_version != 10 {
            return Err(FydbError::Protocol(format!(
                "unsupported protocol version: {protocol_version}"
            )));
        }

        let server_version = read_null_terminated_string(input, &mut cursor)?;
        let connection_id = u32::from_le_bytes(read_array(input, &mut cursor)?);
        let mut auth_plugin_data = read_bytes(input, &mut cursor, 8)?;
        skip_bytes(input, &mut cursor, 1)?;

        let capability_lower = u16::from_le_bytes(read_array(input, &mut cursor)?) as u32;
        let character_set = read_u8(input, &mut cursor)?;
        let status_flags = StatusFlags::from_bits_truncate(u16::from_le_bytes(read_array(
            input,
            &mut cursor,
        )?));
        let capability_upper = u16::from_le_bytes(read_array(input, &mut cursor)?) as u32;
        let capability_flags = CapabilityFlags::from_bits_truncate(capability_lower | (capability_upper << 16));
        let auth_plugin_data_len = read_u8(input, &mut cursor)? as usize;
        skip_bytes(input, &mut cursor, 10)?;

        if capability_flags.contains(CapabilityFlags::SECURE_CONNECTION) {
            let declared_payload_len = auth_plugin_data_len.saturating_sub(1);
            let second_part_length = declared_payload_len.saturating_sub(8).max(13);
            let second_part = read_bytes(input, &mut cursor, second_part_length)?;
            if cursor < input.len() && input[cursor] == 0 {
                cursor += 1;
            }

            let effective_length = declared_payload_len.saturating_sub(8);
            auth_plugin_data.extend(second_part.into_iter().take(effective_length));
        }

        let auth_plugin_name = if capability_flags.contains(CapabilityFlags::PLUGIN_AUTH) && cursor < input.len() {
            read_null_terminated_string(input, &mut cursor)?
        } else {
            "mysql_native_password".to_string()
        };

        Ok(Self {
            protocol_version,
            server_version,
            connection_id,
            auth_plugin_data,
            capability_flags,
            character_set,
            status_flags,
            auth_plugin_name,
        })
    }
}

impl CapabilityFlags {
    pub fn default_capabilities() -> Self {
        Self::LONG_PASSWORD
            | Self::LONG_FLAG
            | Self::CONNECT_WITH_DB
            | Self::PROTOCOL_41
            | Self::TRANSACTIONS
            | Self::SECURE_CONNECTION
            | Self::MULTI_RESULTS
            | Self::PLUGIN_AUTH
            | Self::CONNECT_ATTRS
            | Self::PLUGIN_AUTH_LENENC_CLIENT_DATA
    }

    pub fn names(self) -> Vec<&'static str> {
        let mut names = Vec::new();

        if self.contains(Self::LONG_PASSWORD) {
            names.push("LONG_PASSWORD");
        }
        if self.contains(Self::LONG_FLAG) {
            names.push("LONG_FLAG");
        }
        if self.contains(Self::CONNECT_WITH_DB) {
            names.push("CONNECT_WITH_DB");
        }
        if self.contains(Self::PROTOCOL_41) {
            names.push("PROTOCOL_41");
        }
        if self.contains(Self::TRANSACTIONS) {
            names.push("TRANSACTIONS");
        }
        if self.contains(Self::SECURE_CONNECTION) {
            names.push("SECURE_CONNECTION");
        }
        if self.contains(Self::MULTI_STATEMENTS) {
            names.push("MULTI_STATEMENTS");
        }
        if self.contains(Self::MULTI_RESULTS) {
            names.push("MULTI_RESULTS");
        }
        if self.contains(Self::PLUGIN_AUTH) {
            names.push("PLUGIN_AUTH");
        }
        if self.contains(Self::CONNECT_ATTRS) {
            names.push("CONNECT_ATTRS");
        }
        if self.contains(Self::PLUGIN_AUTH_LENENC_CLIENT_DATA) {
            names.push("PLUGIN_AUTH_LENENC_CLIENT_DATA");
        }
        if self.contains(Self::SESSION_TRACK) {
            names.push("SESSION_TRACK");
        }
        if self.contains(Self::DEPRECATE_EOF) {
            names.push("DEPRECATE_EOF");
        }

        names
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
    let start = *cursor;
    let Some(offset) = input[start..].iter().position(|byte| *byte == 0) else {
        return Err(FydbError::Protocol(
            "null-terminated string is missing terminator".to_string(),
        ));
    };

    let end = start + offset;
    let value = String::from_utf8(input[start..end].to_vec())
        .map_err(|error| FydbError::Protocol(format!("invalid utf8 string: {error}")))?;
    *cursor = end + 1;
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
    use super::{CapabilityFlags, HandshakeV10};

    #[test]
    fn handshake_roundtrip_preserves_core_fields() {
        let handshake = HandshakeV10::new("5.7.0-fydb-0.1");
        let encoded = handshake.encode();
        let decoded = HandshakeV10::decode(&encoded).expect("handshake should decode");

        assert_eq!(decoded.protocol_version, 10);
        assert_eq!(decoded.server_version, handshake.server_version);
        assert_eq!(decoded.connection_id, handshake.connection_id);
        assert_eq!(decoded.auth_plugin_name, handshake.auth_plugin_name);
        assert_eq!(decoded.auth_plugin_data, handshake.auth_plugin_data);
        assert!(decoded.capability_flags.contains(CapabilityFlags::PROTOCOL_41));
    }
}
