use fydb_common::{FydbError, Result};
use tokio::io::AsyncRead;

use crate::{EofPacket, ErrPacket, OkPacket, StatusFlags, read_packet};

pub mod column_type {
    pub const LONG_LONG: u8 = 0x08;
    pub const NEWDECIMAL: u8 = 0xf6;
    pub const VAR_STRING: u8 = 0xfd;
    pub const TINY: u8 = 0x01;
    pub const SHORT: u8 = 0x02;
    pub const LONG: u8 = 0x03;
    pub const FLOAT: u8 = 0x04;
    pub const DOUBLE: u8 = 0x05;
    pub const TIMESTAMP: u8 = 0x07;
    pub const INT24: u8 = 0x09;
    pub const DATE: u8 = 0x0a;
    pub const TIME: u8 = 0x0b;
    pub const DATETIME: u8 = 0x0c;
    pub const BLOB: u8 = 0xfc;
    pub const STRING: u8 = 0xfe;
}

pub mod column_flags {
    pub const NOT_NULL: u16 = 0x0001;
    pub const PRI_KEY: u16 = 0x0002;
    pub const UNIQUE_KEY: u16 = 0x0004;
    pub const MULTIPLE_KEY: u16 = 0x0008;
    pub const BLOB_FLAG: u16 = 0x0010;
    pub const UNSIGNED: u16 = 0x0020;
    pub const AUTO_INCREMENT: u16 = 0x0200;
    pub const NUM_FLAG: u16 = 0x8000;
    pub const BINARY: u16 = 0x0080;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnDefinition {
    pub schema: String,
    pub table: String,
    pub name: String,
    pub column_type: u8,
    pub column_length: u32,
    pub flags: u16,
    pub decimals: u8,
    pub character_set: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextResultset {
    pub columns: Vec<ColumnDefinition>,
    pub rows: Vec<Vec<Option<String>>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryResponse {
    Ok(OkPacket),
    Err(ErrPacket),
    Resultset(TextResultset),
}

impl TextResultset {
    pub fn encode_packets(&self, status_flags: StatusFlags) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        packets.push(encode_lenenc_int(self.columns.len() as u64));

        for column in &self.columns {
            packets.push(column.encode());
        }

        packets.push(
            EofPacket {
                warnings: 0,
                status_flags,
            }
            .encode(),
        );

        for row in &self.rows {
            packets.push(encode_row(row));
        }

        packets.push(
            EofPacket {
                warnings: 0,
                status_flags,
            }
            .encode(),
        );

        packets
    }

    pub fn encode_binary_packets(&self, status_flags: StatusFlags) -> Vec<Vec<u8>> {
        let mut packets = Vec::new();
        packets.push(encode_lenenc_int(self.columns.len() as u64));

        for column in &self.columns {
            packets.push(column.encode());
        }

        packets.push(
            EofPacket {
                warnings: 0,
                status_flags,
            }
            .encode(),
        );

        for row in &self.rows {
            packets.push(encode_binary_row(row, &self.columns));
        }

        packets.push(
            EofPacket {
                warnings: 0,
                status_flags,
            }
            .encode(),
        );

        packets
    }
}

impl ColumnDefinition {
    pub fn string(schema: impl Into<String>, table: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            schema: schema.into(),
            table: table.into(),
            name: name.into(),
            column_type: column_type::VAR_STRING,
            column_length: 1024,
            flags: 0,
            decimals: 0,
            character_set: 45, // utf8mb4_general_ci
        }
    }

    pub fn int64(schema: impl Into<String>, table: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            schema: schema.into(),
            table: table.into(),
            name: name.into(),
            column_type: column_type::LONG_LONG,
            column_length: 20,
            flags: column_flags::NUM_FLAG,
            decimals: 0,
            character_set: 63, // binary
        }
    }

    pub fn decimal(
        schema: impl Into<String>,
        table: impl Into<String>,
        name: impl Into<String>,
    ) -> Self {
        Self {
            schema: schema.into(),
            table: table.into(),
            name: name.into(),
            column_type: column_type::NEWDECIMAL,
            column_length: 32,
            flags: column_flags::NUM_FLAG,
            decimals: 2,
            character_set: 63, // binary
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut payload = Vec::with_capacity(64);
        write_lenenc_str(&mut payload, "def");
        write_lenenc_str(&mut payload, &self.schema);
        write_lenenc_str(&mut payload, &self.table);
        write_lenenc_str(&mut payload, &self.table);
        write_lenenc_str(&mut payload, &self.name);
        write_lenenc_str(&mut payload, &self.name);
        payload.push(0x0c);
        payload.extend_from_slice(&self.character_set.to_le_bytes());
        payload.extend_from_slice(&self.column_length.to_le_bytes());
        payload.push(self.column_type);
        payload.extend_from_slice(&self.flags.to_le_bytes());
        payload.push(self.decimals);
        payload.extend_from_slice(&[0_u8; 2]);
        payload
    }

    fn decode(payload: &[u8]) -> Result<Self> {
        let mut cursor = 0_usize;
        let _catalog = read_lenenc_string(payload, &mut cursor)?;
        let schema = read_lenenc_string(payload, &mut cursor)?;
        let table = read_lenenc_string(payload, &mut cursor)?;
        let _org_table = read_lenenc_string(payload, &mut cursor)?;
        let name = read_lenenc_string(payload, &mut cursor)?;
        let _org_name = read_lenenc_string(payload, &mut cursor)?;
        let _fixed_len = read_lenenc_int(payload, &mut cursor)?;
        let character_set = u16::from_le_bytes(read_array(payload, &mut cursor)?);
        let column_length = u32::from_le_bytes(read_array(payload, &mut cursor)?);
        let column_type = read_u8(payload, &mut cursor)?;
        let flags = u16::from_le_bytes(read_array(payload, &mut cursor)?);
        let decimals = read_u8(payload, &mut cursor)?;
        let _filler = read_array::<2>(payload, &mut cursor)?;

        Ok(Self {
            schema,
            table,
            name,
            column_type,
            column_length,
            flags,
            decimals,
            character_set,
        })
    }
}

/// Encode a COM_STMT_PREPARE OK response.
/// Returns the full packets (response header + column defs + params).
pub fn encode_stmt_prepare_ok(
    statement_id: u32,
    num_columns: u16,
    num_params: u16,
    columns: &[ColumnDefinition],
    status_flags: StatusFlags,
) -> Vec<Vec<u8>> {
    let mut packets = Vec::new();

    // COM_STMT_PREPARE_OK header
    let mut header = Vec::with_capacity(12);
    header.push(0x00); // OK marker
    header.extend_from_slice(&statement_id.to_le_bytes());
    header.extend_from_slice(&num_columns.to_le_bytes());
    header.extend_from_slice(&num_params.to_le_bytes());
    header.push(0x00); // filler
    header.extend_from_slice(&0_u16.to_le_bytes()); // warning count
    packets.push(header);

    // If there are params, send param definitions + EOF
    if num_params > 0 {
        for _ in 0..num_params {
            packets.push(ColumnDefinition::string("", "", "?").encode());
        }
        packets.push(
            EofPacket {
                warnings: 0,
                status_flags,
            }
            .encode(),
        );
    }

    // If there are columns, send column definitions + EOF
    if num_columns > 0 {
        for col in columns {
            packets.push(col.encode());
        }
        packets.push(
            EofPacket {
                warnings: 0,
                status_flags,
            }
            .encode(),
        );
    }

    packets
}

pub async fn read_query_response<R>(reader: &mut R) -> Result<QueryResponse>
where
    R: AsyncRead + Unpin,
{
    let first_packet = read_packet(reader).await?;

    match first_packet.payload.first().copied() {
        Some(0x00) => Ok(QueryResponse::Ok(OkPacket::decode(&first_packet.payload)?)),
        Some(0xff) => Ok(QueryResponse::Err(ErrPacket::decode(&first_packet.payload)?)),
        _ => {
            let mut cursor = 0_usize;
            let column_count = read_lenenc_int(&first_packet.payload, &mut cursor)? as usize;
            let mut columns = Vec::with_capacity(column_count);

            for _ in 0..column_count {
                let packet = read_packet(reader).await?;
                columns.push(ColumnDefinition::decode(&packet.payload)?);
            }

            let terminator = read_packet(reader).await?;
            if !EofPacket::is_eof_payload(&terminator.payload) && terminator.payload.first() != Some(&0x00) {
                return Err(FydbError::Protocol(
                    "expected resultset metadata terminator".to_string(),
                ));
            }

            let mut rows = Vec::new();
            loop {
                let packet = read_packet(reader).await?;
                if EofPacket::is_eof_payload(&packet.payload) || packet.payload.first() == Some(&0x00) {
                    break;
                }

                rows.push(decode_row(&packet.payload, columns.len())?);
            }

            Ok(QueryResponse::Resultset(TextResultset { columns, rows }))
        }
    }
}

fn encode_row(row: &[Option<String>]) -> Vec<u8> {
    let mut payload = Vec::new();
    for value in row {
        match value {
            Some(value) => write_lenenc_str(&mut payload, value),
            None => payload.push(0xfb),
        }
    }
    payload
}

fn encode_binary_row(row: &[Option<String>], columns: &[ColumnDefinition]) -> Vec<u8> {
    let mut payload = Vec::new();
    payload.push(0x00);

    let null_bitmap_len = (columns.len() + 7 + 2) / 8;
    let mut null_bitmap = vec![0u8; null_bitmap_len];
    for (idx, value) in row.iter().enumerate() {
        if value.is_none() {
            let bit = idx + 2;
            null_bitmap[bit / 8] |= 1 << (bit % 8);
        }
    }
    payload.extend_from_slice(&null_bitmap);

    for (value, column) in row.iter().zip(columns) {
        if let Some(value) = value {
            encode_binary_value(&mut payload, value, column);
        }
    }

    payload
}

fn encode_binary_value(output: &mut Vec<u8>, value: &str, column: &ColumnDefinition) {
    match column.column_type {
        column_type::TINY => {
            let parsed = value.parse::<i8>().unwrap_or(0);
            output.push(parsed as u8);
        }
        column_type::SHORT => {
            let parsed = value.parse::<i16>().unwrap_or(0);
            output.extend_from_slice(&parsed.to_le_bytes());
        }
        column_type::LONG | column_type::INT24 => {
            let parsed = value.parse::<i32>().unwrap_or(0);
            output.extend_from_slice(&parsed.to_le_bytes());
        }
        column_type::LONG_LONG => {
            let parsed = value.parse::<i64>().unwrap_or(0);
            output.extend_from_slice(&parsed.to_le_bytes());
        }
        column_type::FLOAT => {
            let parsed = value.parse::<f32>().unwrap_or(0.0);
            output.extend_from_slice(&parsed.to_le_bytes());
        }
        column_type::DOUBLE => {
            let parsed = value.parse::<f64>().unwrap_or(0.0);
            output.extend_from_slice(&parsed.to_le_bytes());
        }
        column_type::NEWDECIMAL
        | column_type::VAR_STRING
        | column_type::STRING
        | column_type::BLOB => write_lenenc_str(output, value),
        _ => write_lenenc_str(output, value),
    }
}

fn decode_row(payload: &[u8], columns: usize) -> Result<Vec<Option<String>>> {
    let mut cursor = 0_usize;
    let mut row = Vec::with_capacity(columns);

    for _ in 0..columns {
        if cursor >= payload.len() {
            return Err(FydbError::Protocol(
                "row payload ended before all columns were decoded".to_string(),
            ));
        }

        if payload[cursor] == 0xfb {
            cursor += 1;
            row.push(None);
            continue;
        }

        row.push(Some(read_lenenc_string(payload, &mut cursor)?));
    }

    Ok(row)
}

fn write_lenenc_str(output: &mut Vec<u8>, value: &str) {
    write_lenenc_int(output, value.len() as u64);
    output.extend_from_slice(value.as_bytes());
}

fn encode_lenenc_int(value: u64) -> Vec<u8> {
    let mut output = Vec::new();
    write_lenenc_int(&mut output, value);
    output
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

fn read_lenenc_string(input: &[u8], cursor: &mut usize) -> Result<String> {
    let len = read_lenenc_int(input, cursor)? as usize;
    let bytes = read_bytes(input, cursor, len)?;
    String::from_utf8(bytes).map_err(|error| FydbError::Protocol(format!("invalid utf8 string: {error}")))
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
    use super::{ColumnDefinition, QueryResponse, TextResultset, column_type};
    use crate::{StatusFlags, read_query_response, write_packet};
    use tokio::io::duplex;

    #[tokio::test]
    async fn read_resultset_roundtrip_preserves_rows() {
        let resultset = TextResultset {
            columns: vec![ColumnDefinition {
                schema: "system".to_string(),
                table: "".to_string(),
                name: "Database".to_string(),
                column_type: column_type::VAR_STRING,
                column_length: 1024,
                flags: 0,
                decimals: 0,
                character_set: 45,
            }],
            rows: vec![vec![Some("system".to_string())]],
        };

        let packets = resultset.encode_packets(StatusFlags::AUTOCOMMIT);
        let (mut writer, mut reader) = duplex(256);

        for (index, payload) in packets.iter().enumerate() {
            write_packet(&mut writer, (index + 1) as u8, payload)
                .await
                .expect("packet write should succeed");
        }

        match read_query_response(&mut reader)
            .await
            .expect("resultset should decode")
        {
            QueryResponse::Resultset(decoded) => {
                assert_eq!(decoded.rows.len(), 1);
                assert_eq!(decoded.rows[0][0].as_deref(), Some("system"));
            }
            response => panic!("expected resultset, got {response:?}"),
        }
    }

    #[test]
    fn encode_binary_packets_marks_nulls_and_numeric_values() {
        let resultset = TextResultset {
            columns: vec![
                ColumnDefinition::int64("", "", "id"),
                ColumnDefinition::string("", "", "name"),
            ],
            rows: vec![vec![Some("7".to_string()), None]],
        };

        let packets = resultset.encode_binary_packets(StatusFlags::empty());
        let row_packet = &packets[4];
        assert_eq!(row_packet[0], 0x00);
        assert_eq!(row_packet[1], 0x08);
        assert_eq!(&row_packet[2..10], &7i64.to_le_bytes());
    }
}
