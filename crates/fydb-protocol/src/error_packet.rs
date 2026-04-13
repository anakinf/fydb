use fydb_common::{FydbError, Result};

pub const SQLSTATE_GENERAL_ERROR: &str = "HY000";
pub const SQLSTATE_ACCESS_DENIED: &str = "28000";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrPacket {
    pub code: u16,
    pub sql_state: String,
    pub message: String,
}

pub fn encode_err_packet(code: u16, sql_state: &str, message: &str) -> Vec<u8> {
    let mut payload = Vec::with_capacity(9 + message.len());
    payload.push(0xff);
    payload.extend_from_slice(&code.to_le_bytes());
    payload.push(b'#');

    let mut state = [b'H', b'Y', b'0', b'0', b'0'];
    for (index, byte) in sql_state.as_bytes().iter().copied().take(5).enumerate() {
        state[index] = byte;
    }

    payload.extend_from_slice(&state);
    payload.extend_from_slice(message.as_bytes());
    payload
}

impl ErrPacket {
    pub fn decode(payload: &[u8]) -> Result<Self> {
        if payload.len() < 9 || payload[0] != 0xff {
            return Err(FydbError::Protocol(
                "payload is not a valid ERR packet".to_string(),
            ));
        }

        let code = u16::from_le_bytes([payload[1], payload[2]]);
        let sql_state = String::from_utf8(payload[4..9].to_vec())
            .map_err(|error| FydbError::Protocol(format!("invalid sql state: {error}")))?;
        let message = String::from_utf8(payload[9..].to_vec())
            .map_err(|error| FydbError::Protocol(format!("invalid err message: {error}")))?;

        Ok(Self {
            code,
            sql_state,
            message,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{ErrPacket, SQLSTATE_GENERAL_ERROR, encode_err_packet};

    #[test]
    fn err_packet_contains_sql_state_marker() {
        let payload = encode_err_packet(1064, SQLSTATE_GENERAL_ERROR, "syntax error");
        assert_eq!(payload[0], 0xff);
        assert_eq!(payload[3], b'#');
    }

    #[test]
    fn err_packet_roundtrip_preserves_message() {
        let payload = encode_err_packet(1045, SQLSTATE_GENERAL_ERROR, "access denied");
        let err = ErrPacket::decode(&payload).expect("err packet should decode");
        assert_eq!(err.code, 1045);
        assert_eq!(err.message, "access denied");
    }
}
