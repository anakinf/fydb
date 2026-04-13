use fydb_common::{FydbError, Result};

pub const COM_QUIT: u8 = 0x01;
pub const COM_INIT_DB: u8 = 0x02;
pub const COM_QUERY: u8 = 0x03;
pub const COM_FIELD_LIST: u8 = 0x04;
pub const COM_STATISTICS: u8 = 0x09;
pub const COM_PING: u8 = 0x0e;
pub const COM_REGISTER_SLAVE: u8 = 0x15;
pub const COM_BINLOG_DUMP: u8 = 0x12;
pub const COM_STMT_PREPARE: u8 = 0x16;
pub const COM_STMT_EXECUTE: u8 = 0x17;
pub const COM_STMT_CLOSE: u8 = 0x19;
pub const COM_STMT_RESET: u8 = 0x1a;
pub const COM_SET_OPTION: u8 = 0x1b;
pub const COM_RESET_CONNECTION: u8 = 0x1f;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Quit,
    InitDb(String),
    Query(String),
    FieldList { table: String },
    Statistics,
    Ping,
    StmtPrepare(String),
    StmtExecute { statement_id: u32, params: Vec<u8> },
    StmtClose { statement_id: u32 },
    StmtReset { statement_id: u32 },
    SetOption { option: u16 },
    ResetConnection,
    RegisterSlave { server_id: u32 },
    BinlogDump { position: u32, flags: u16, server_id: u32, filename: String },
    Unsupported { code: u8, payload: Vec<u8> },
}

pub fn decode_command(payload: &[u8]) -> Result<Command> {
    let Some((&code, body)) = payload.split_first() else {
        return Err(FydbError::Protocol("empty command packet".to_string()));
    };

    match code {
        COM_QUIT => Ok(Command::Quit),
        COM_INIT_DB => {
            let db = String::from_utf8(body.to_vec())
                .map_err(|error| FydbError::Protocol(format!("invalid init_db payload: {error}")))?;
            Ok(Command::InitDb(db))
        }
        COM_QUERY => {
            let sql = String::from_utf8(body.to_vec())
                .map_err(|error| FydbError::Protocol(format!("invalid query payload: {error}")))?;
            Ok(Command::Query(sql))
        }
        COM_FIELD_LIST => {
            let table = body.split(|&b| b == 0).next().unwrap_or(body);
            let table = String::from_utf8(table.to_vec())
                .map_err(|error| FydbError::Protocol(format!("invalid field_list payload: {error}")))?;
            Ok(Command::FieldList { table })
        }
        COM_STATISTICS => Ok(Command::Statistics),
        COM_PING => Ok(Command::Ping),
        COM_STMT_PREPARE => {
            let sql = String::from_utf8(body.to_vec())
                .map_err(|error| FydbError::Protocol(format!("invalid stmt_prepare payload: {error}")))?;
            Ok(Command::StmtPrepare(sql))
        }
        COM_STMT_EXECUTE => {
            if body.len() < 4 {
                return Err(FydbError::Protocol("stmt_execute payload too short".to_string()));
            }
            let statement_id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let params = body.get(4..).unwrap_or(&[]).to_vec();
            Ok(Command::StmtExecute { statement_id, params })
        }
        COM_STMT_CLOSE => {
            if body.len() < 4 {
                return Err(FydbError::Protocol("stmt_close payload too short".to_string()));
            }
            let statement_id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            Ok(Command::StmtClose { statement_id })
        }
        COM_STMT_RESET => {
            if body.len() < 4 {
                return Err(FydbError::Protocol("stmt_reset payload too short".to_string()));
            }
            let statement_id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            Ok(Command::StmtReset { statement_id })
        }
        COM_SET_OPTION => {
            let option = if body.len() >= 2 {
                u16::from_le_bytes([body[0], body[1]])
            } else {
                0
            };
            Ok(Command::SetOption { option })
        }
        COM_RESET_CONNECTION => Ok(Command::ResetConnection),
        COM_REGISTER_SLAVE => {
            let server_id = if body.len() >= 4 {
                u32::from_le_bytes([body[0], body[1], body[2], body[3]])
            } else {
                0
            };
            Ok(Command::RegisterSlave { server_id })
        }
        COM_BINLOG_DUMP => {
            if body.len() < 10 {
                return Err(FydbError::Protocol("binlog_dump payload too short".to_string()));
            }
            let position = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            let flags = u16::from_le_bytes([body[4], body[5]]);
            let server_id = u32::from_le_bytes([body[6], body[7], body[8], body[9]]);
            let filename = if body.len() > 10 {
                let fname_bytes = &body[10..];
                let fname_bytes = fname_bytes.split(|&b| b == 0).next().unwrap_or(fname_bytes);
                String::from_utf8_lossy(fname_bytes).to_string()
            } else {
                String::new()
            };
            Ok(Command::BinlogDump { position, flags, server_id, filename })
        }
        _ => Ok(Command::Unsupported {
            code,
            payload: body.to_vec(),
        }),
    }
}

pub fn encode_query_command(sql: &str) -> Vec<u8> {
    let mut payload = Vec::with_capacity(1 + sql.len());
    payload.push(COM_QUERY);
    payload.extend_from_slice(sql.as_bytes());
    payload
}

/// Decode binary parameter values from a `COM_STMT_EXECUTE` params payload.
///
/// MySQL binary protocol layout (after the 4-byte statement_id + 1-byte flags +
/// 4-byte iteration-count that are already stripped by [`decode_command`]):
///
/// ```text
/// null_bitmap  (param_count + 7) / 8  bytes
/// new_params   1 byte  (1 = types follow, 0 = reuse previous)
/// [type pairs] param_count * 2 bytes  (only when new_params == 1)
/// [values]     variable-length binary values for non-NULL params
/// ```
///
/// Returns a `Vec<Option<String>>` – `None` means SQL NULL.
/// All numeric types are stringified (e.g., `"42"`, `"3.14"`) so they can be
/// substituted directly into the SQL template.
pub fn decode_binary_params(params_payload: &[u8], param_count: u16) -> Vec<Option<String>> {
    let n = param_count as usize;
    if n == 0 {
        return Vec::new();
    }

    // COM_STMT_EXECUTE layout: flags(1) + iteration-count(4) + null_bitmap + new_params_flag + ...
    // The `params` field in StmtExecute already starts right after the 4-byte statement_id,
    // so the layout here is: flags(1) + iteration_count(4) + null_bitmap + new_params + ...
    let mut pos = 0usize;
    let data = params_payload;

    // Skip flags (1 byte) + iteration-count (4 bytes)
    if data.len() < 5 {
        return vec![None; n];
    }
    pos += 5; // skip flags + iteration_count

    // Null bitmap
    let null_bitmap_len = (n + 7) / 8;
    if data.len() < pos + null_bitmap_len {
        return vec![None; n];
    }
    let null_bitmap = &data[pos..pos + null_bitmap_len];
    pos += null_bitmap_len;

    // new_params_bound_flag
    if pos >= data.len() {
        return vec![None; n];
    }
    let new_params_flag = data[pos];
    pos += 1;

    // Types (only present when new_params_flag == 1)
    let mut types: Vec<u8> = vec![0xfd; n]; // default to VAR_STRING
    if new_params_flag == 1 {
        for i in 0..n {
            if pos + 1 < data.len() {
                types[i] = data[pos]; // type byte
                // data[pos+1] is the unsigned flag, skip
                pos += 2;
            }
        }
    }

    let mut result: Vec<Option<String>> = Vec::with_capacity(n);
    for i in 0..n {
        // Check null bitmap
        let is_null = (null_bitmap[i / 8] >> (i % 8)) & 1 == 1;
        if is_null {
            result.push(None);
            continue;
        }

        let type_byte = types[i];
        match decode_one_binary_value(data, &mut pos, type_byte) {
            Some(val) => result.push(Some(val)),
            None => result.push(None),
        }
    }
    result
}

fn decode_one_binary_value(data: &[u8], pos: &mut usize, type_byte: u8) -> Option<String> {
    // MySQL binary types (from https://dev.mysql.com/doc/internals/en/binary-protocol-value.html)
    match type_byte {
        // MYSQL_TYPE_TINY (1 byte)
        0x01 => {
            if *pos >= data.len() { return None; }
            let v = data[*pos] as i8;
            *pos += 1;
            Some(v.to_string())
        }
        // MYSQL_TYPE_SHORT | MYSQL_TYPE_YEAR (2 bytes LE)
        0x02 | 0x0d => {
            if *pos + 1 >= data.len() { return None; }
            let v = i16::from_le_bytes([data[*pos], data[*pos + 1]]);
            *pos += 2;
            Some(v.to_string())
        }
        // MYSQL_TYPE_LONG | MYSQL_TYPE_INT24 (4 bytes LE)
        0x03 | 0x09 => {
            if *pos + 3 >= data.len() { return None; }
            let v = i32::from_le_bytes([data[*pos], data[*pos+1], data[*pos+2], data[*pos+3]]);
            *pos += 4;
            Some(v.to_string())
        }
        // MYSQL_TYPE_LONGLONG (8 bytes LE)
        0x08 => {
            if *pos + 7 >= data.len() { return None; }
            let bytes = &data[*pos..*pos+8];
            let v = i64::from_le_bytes(bytes.try_into().ok()?);
            *pos += 8;
            Some(v.to_string())
        }
        // MYSQL_TYPE_FLOAT (4 bytes IEEE754)
        0x04 => {
            if *pos + 3 >= data.len() { return None; }
            let v = f32::from_le_bytes([data[*pos], data[*pos+1], data[*pos+2], data[*pos+3]]);
            *pos += 4;
            Some(v.to_string())
        }
        // MYSQL_TYPE_DOUBLE (8 bytes IEEE754)
        0x05 => {
            if *pos + 7 >= data.len() { return None; }
            let bytes = &data[*pos..*pos+8];
            let v = f64::from_le_bytes(bytes.try_into().ok()?);
            *pos += 8;
            Some(v.to_string())
        }
        // MYSQL_TYPE_DATE | MYSQL_TYPE_DATETIME | MYSQL_TYPE_TIMESTAMP
        0x0a | 0x0c | 0x07 => {
            if *pos >= data.len() { return None; }
            let len = data[*pos] as usize;
            *pos += 1;
            if *pos + len > data.len() { return None; }
            let date_bytes = &data[*pos..*pos + len];
            *pos += len;
            // Build date string
            let val = if len == 0 {
                "0000-00-00".to_string()
            } else if len >= 4 {
                let year = u16::from_le_bytes([date_bytes[0], date_bytes[1]]);
                let month = date_bytes[2];
                let day = date_bytes[3];
                if len >= 7 {
                    let hour = date_bytes[4];
                    let minute = date_bytes[5];
                    let second = date_bytes[6];
                    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", year, month, day, hour, minute, second)
                } else {
                    format!("{:04}-{:02}-{:02}", year, month, day)
                }
            } else {
                "0000-00-00".to_string()
            };
            Some(val)
        }
        // MYSQL_TYPE_TIME
        0x0b => {
            if *pos >= data.len() { return None; }
            let len = data[*pos] as usize;
            *pos += 1;
            if *pos + len > data.len() { return None; }
            let tb = &data[*pos..*pos + len];
            *pos += len;
            if len == 0 {
                return Some("00:00:00".to_string());
            }
            let neg = tb[0];
            let days = if len >= 5 { u32::from_le_bytes([tb[1], tb[2], tb[3], tb[4]]) } else { 0 };
            let hour = if len >= 6 { tb[5] } else { 0 };
            let minute = if len >= 7 { tb[6] } else { 0 };
            let second = if len >= 8 { tb[7] } else { 0 };
            let total_hours = days * 24 + u32::from(hour);
            let sign = if neg == 1 { "-" } else { "" };
            Some(format!("{}{:02}:{:02}:{:02}", sign, total_hours, minute, second))
        }
        // MYSQL_TYPE_NULL
        0x06 => Some("NULL".to_string()),
        // All string-like types: length-encoded string
        // VAR_STRING(0xfd), STRING(0xfe), BLOB(0xfc), VARCHAR(0x0f), BIT(0x10),
        // NEWDECIMAL(0xf6), ENUM(0xf7), SET(0xf8), TINY_BLOB(0xf9), MEDIUM_BLOB(0xfa),
        // LONG_BLOB(0xfb), GEOMETRY(0xff)
        _ => {
            // Length-encoded integer for the string length
            let (str_len, consumed) = read_length_encoded_int(data, *pos)?;
            *pos += consumed;
            if *pos + str_len > data.len() { return None; }
            let s = std::str::from_utf8(&data[*pos..*pos + str_len]).ok()?;
            *pos += str_len;
            Some(s.to_string())
        }
    }
}

/// Read a MySQL length-encoded integer from `data[pos..]`.
/// Returns `(value, bytes_consumed)`.
fn read_length_encoded_int(data: &[u8], pos: usize) -> Option<(usize, usize)> {
    if pos >= data.len() {
        return None;
    }
    match data[pos] {
        0xfb => Some((0, 1)), // NULL indicator — treat as 0-length string
        0xfc => {
            if pos + 2 >= data.len() { return None; }
            let v = u16::from_le_bytes([data[pos+1], data[pos+2]]) as usize;
            Some((v, 3))
        }
        0xfd => {
            if pos + 3 >= data.len() { return None; }
            let v = u32::from_le_bytes([data[pos+1], data[pos+2], data[pos+3], 0]) as usize;
            Some((v, 4))
        }
        0xfe => {
            if pos + 8 >= data.len() { return None; }
            let v = u64::from_le_bytes(data[pos+1..pos+9].try_into().ok()?) as usize;
            Some((v, 9))
        }
        n => Some((n as usize, 1)),
    }
}

/// Substitute positional `?` placeholders in `sql` with the given string values.
/// Values are single-quoted and SQL-escaped; NULL values become the literal `NULL`.
pub fn substitute_params(sql: &str, params: &[Option<String>]) -> String {
    if params.is_empty() {
        return sql.to_string();
    }
    let mut result = String::with_capacity(sql.len() + params.len() * 8);
    let mut param_idx = 0;
    let mut in_quote: Option<char> = None;
    let mut chars = sql.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(q) = in_quote {
            result.push(ch);
            if ch == '\\' {
                if let Some(next) = chars.next() {
                    result.push(next);
                }
            } else if ch == q {
                in_quote = None;
            }
        } else {
            match ch {
                '\'' | '"' | '`' => {
                    in_quote = Some(ch);
                    result.push(ch);
                }
                '?' => {
                    if param_idx < params.len() {
                        match &params[param_idx] {
                            None => result.push_str("NULL"),
                            Some(val) => {
                                // Quote as string literal with basic escaping
                                result.push('\'');
                                for c in val.chars() {
                                    if c == '\'' { result.push('\''); }
                                    if c == '\\' { result.push('\\'); }
                                    result.push(c);
                                }
                                result.push('\'');
                            }
                        }
                        param_idx += 1;
                    } else {
                        result.push(ch);
                    }
                }
                _ => result.push(ch),
            }
        }
    }
    result
}

/// Encode a binlog event as a replication stream packet.
///
/// MySQL replication protocol format:
/// - `[0x00]`  OK marker
/// - `position` (4 bytes LE)
/// - `timestamp` (4 bytes LE)
/// - `gtid_len` (2 bytes LE) + GTID string
/// - `stmt_len` (4 bytes LE) + SQL statement
pub fn encode_binlog_event_packet(position: u64, timestamp: u64, gtid: &str, statement: &str) -> Vec<u8> {
    let gtid_bytes = gtid.as_bytes();
    let stmt_bytes = statement.as_bytes();
    let total = 1 + 4 + 4 + 2 + gtid_bytes.len() + 4 + stmt_bytes.len();
    let mut buf = Vec::with_capacity(total);
    buf.push(0x00); // OK marker
    buf.extend_from_slice(&(position as u32).to_le_bytes());
    buf.extend_from_slice(&(timestamp as u32).to_le_bytes());
    buf.extend_from_slice(&(gtid_bytes.len() as u16).to_le_bytes());
    buf.extend_from_slice(gtid_bytes);
    buf.extend_from_slice(&(stmt_bytes.len() as u32).to_le_bytes());
    buf.extend_from_slice(stmt_bytes);
    buf
}

/// Encode a heartbeat packet for replication keep-alive.
pub fn encode_binlog_heartbeat_packet(position: u64) -> Vec<u8> {
    let mut buf = Vec::with_capacity(5);
    buf.push(0x00); // OK marker
    buf.extend_from_slice(&(position as u32).to_le_bytes());
    buf
}

#[cfg(test)]
mod tests {
    use super::{
        COM_PING, COM_QUERY, Command, decode_command, encode_query_command,
        decode_binary_params, substitute_params,
    };

    #[test]
    fn decode_query_command_reads_sql() {
        let command = decode_command(&[COM_QUERY, b'S', b'E', b'L']).expect("command should decode");
        assert_eq!(command, Command::Query("SEL".to_string()));
    }

    #[test]
    fn encode_query_command_sets_command_byte() {
        let payload = encode_query_command("SELECT 1");
        assert_eq!(payload[0], COM_QUERY);
    }

    #[test]
    fn decode_ping_command() {
        let command = decode_command(&[COM_PING]).expect("command should decode");
        assert_eq!(command, Command::Ping);
    }

    #[test]
    fn decode_binary_params_single_long() {
        // COM_STMT_EXECUTE params_payload layout (after 4-byte stmt_id which is stripped upstream):
        // flags(1) + iteration_count(4) + null_bitmap(ceil(n/8)) + new_params_bound_flag(1)
        // + type pairs(n*2) + values
        let mut payload: Vec<u8> = vec![];
        payload.push(0x00); // flags
        payload.extend_from_slice(&1u32.to_le_bytes()); // iteration_count
        payload.push(0x00); // null bitmap — no nulls
        payload.push(0x01); // new_params_bound_flag
        payload.push(0x03); // MYSQL_TYPE_LONG
        payload.push(0x00); // unsigned flag
        payload.extend_from_slice(&42i32.to_le_bytes());
        let result = decode_binary_params(&payload, 1);
        assert_eq!(result, vec![Some("42".to_string())]);
    }

    #[test]
    fn decode_binary_params_null_value() {
        // 1 param, null_bitmap bit 0 set = param is NULL
        let mut payload: Vec<u8> = vec![];
        payload.push(0x00); // flags
        payload.extend_from_slice(&1u32.to_le_bytes()); // iteration_count
        payload.push(0x01); // null bitmap — param 0 is null
        payload.push(0x01); // new_params_bound_flag
        payload.push(0x06); // MYSQL_TYPE_NULL
        payload.push(0x00);
        let result = decode_binary_params(&payload, 1);
        assert_eq!(result, vec![None]);
    }

    #[test]
    fn substitute_params_replaces_placeholders() {
        let sql = "INSERT INTO t (a, b) VALUES (?, ?)";
        let params = vec![Some("hello".to_string()), Some("42".to_string())];
        let out = substitute_params(sql, &params);
        assert_eq!(out, "INSERT INTO t (a, b) VALUES ('hello', '42')");
    }

    #[test]
    fn substitute_params_null_becomes_null_keyword() {
        let sql = "UPDATE t SET a = ? WHERE id = ?";
        let params = vec![None, Some("1".to_string())];
        let out = substitute_params(sql, &params);
        assert_eq!(out, "UPDATE t SET a = NULL WHERE id = '1'");
    }

    #[test]
    fn decode_register_slave_command() {
        let mut payload = vec![super::COM_REGISTER_SLAVE];
        payload.extend_from_slice(&42u32.to_le_bytes());
        let cmd = decode_command(&payload).unwrap();
        assert_eq!(cmd, Command::RegisterSlave { server_id: 42 });
    }

    #[test]
    fn decode_binlog_dump_command() {
        let mut payload = vec![super::COM_BINLOG_DUMP];
        payload.extend_from_slice(&100u32.to_le_bytes()); // position
        payload.extend_from_slice(&0u16.to_le_bytes()); // flags
        payload.extend_from_slice(&1u32.to_le_bytes()); // server_id
        payload.extend_from_slice(b"binlog.000001"); // filename
        let cmd = decode_command(&payload).unwrap();
        assert_eq!(cmd, Command::BinlogDump {
            position: 100,
            flags: 0,
            server_id: 1,
            filename: "binlog.000001".to_string(),
        });
    }

    #[test]
    fn encode_binlog_event_packet_format() {
        let pkt = super::encode_binlog_event_packet(42, 1000, "uuid:1", "INSERT INTO t VALUES (1)");
        assert_eq!(pkt[0], 0x00); // OK marker
        let pos = u32::from_le_bytes([pkt[1], pkt[2], pkt[3], pkt[4]]);
        assert_eq!(pos, 42);
        let ts = u32::from_le_bytes([pkt[5], pkt[6], pkt[7], pkt[8]]);
        assert_eq!(ts, 1000);
    }

    #[test]
    fn encode_binlog_heartbeat_packet_format() {
        let pkt = super::encode_binlog_heartbeat_packet(99);
        assert_eq!(pkt[0], 0x00);
        let pos = u32::from_le_bytes([pkt[1], pkt[2], pkt[3], pkt[4]]);
        assert_eq!(pos, 99);
        assert_eq!(pkt.len(), 5);
    }
}
