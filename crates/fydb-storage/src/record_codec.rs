use thiserror::Error;

use crate::Row;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RecordCodecError {
    #[error("record buffer is truncated")]
    Truncated,
    #[error("record contains invalid utf-8")]
    InvalidUtf8,
    #[error("record field count exceeds supported range")]
    FieldCountOverflow,
}

pub fn encode_row_record(row: &Row) -> Result<Vec<u8>, RecordCodecError> {
    let field_count = u16::try_from(row.values.len()).map_err(|_| RecordCodecError::FieldCountOverflow)?;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&row.row_id.to_le_bytes());
    bytes.extend_from_slice(&row.created_transaction_id.to_le_bytes());
    bytes.push(u8::from(row.deleted_transaction_id.is_some()));
    bytes.extend_from_slice(&row.deleted_transaction_id.unwrap_or_default().to_le_bytes());
    bytes.push(u8::from(row.previous_version_row_id.is_some()));
    bytes.extend_from_slice(&row.previous_version_row_id.unwrap_or_default().to_le_bytes());
    bytes.extend_from_slice(&field_count.to_le_bytes());
    for value in &row.values {
        let value_bytes = value.as_bytes();
        let value_len =
            u32::try_from(value_bytes.len()).map_err(|_| RecordCodecError::FieldCountOverflow)?;
        bytes.extend_from_slice(&value_len.to_le_bytes());
        bytes.extend_from_slice(value_bytes);
    }
    Ok(bytes)
}

pub fn decode_row_record(bytes: &[u8]) -> Result<Row, RecordCodecError> {
    let mut cursor = Cursor::new(bytes);
    let row_id = cursor.read_u64()?;
    let created_transaction_id = cursor.read_u64()?;
    let deleted_present = cursor.read_u8()? != 0;
    let deleted_transaction_id = {
        let value = cursor.read_u64()?;
        deleted_present.then_some(value)
    };
    let previous_present = cursor.read_u8()? != 0;
    let previous_version_row_id = {
        let value = cursor.read_u64()?;
        previous_present.then_some(value)
    };
    let field_count = usize::from(cursor.read_u16()?);
    let mut values = Vec::with_capacity(field_count);
    for _ in 0..field_count {
        let len = cursor.read_u32()? as usize;
        let value_bytes = cursor.read_bytes(len)?;
        let value = String::from_utf8(value_bytes.to_vec()).map_err(|_| RecordCodecError::InvalidUtf8)?;
        values.push(value);
    }
    Ok(Row {
        values,
        row_id,
        created_transaction_id,
        deleted_transaction_id,
        previous_version_row_id,
        lsn: 0,
    })
}

struct Cursor<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, offset: 0 }
    }

    fn read_u8(&mut self) -> Result<u8, RecordCodecError> {
        let bytes = self.read_bytes(1)?;
        Ok(bytes[0])
    }

    fn read_u16(&mut self) -> Result<u16, RecordCodecError> {
        let bytes = self.read_bytes(2)?;
        Ok(u16::from_le_bytes([bytes[0], bytes[1]]))
    }

    fn read_u32(&mut self) -> Result<u32, RecordCodecError> {
        let bytes = self.read_bytes(4)?;
        Ok(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn read_u64(&mut self) -> Result<u64, RecordCodecError> {
        let bytes = self.read_bytes(8)?;
        Ok(u64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }

    fn read_bytes(&mut self, len: usize) -> Result<&'a [u8], RecordCodecError> {
        let end = self.offset.checked_add(len).ok_or(RecordCodecError::Truncated)?;
        let slice = self.bytes.get(self.offset..end).ok_or(RecordCodecError::Truncated)?;
        self.offset = end;
        Ok(slice)
    }
}

#[cfg(test)]
mod tests {
    use crate::Row;

    use super::{decode_row_record, encode_row_record, RecordCodecError};

    #[test]
    fn row_record_round_trip_preserves_mvcc_fields() {
        let row = Row {
            values: vec!["alice".to_string(), "admin".to_string()],
            row_id: 42,
            created_transaction_id: 100,
            deleted_transaction_id: Some(150),
            previous_version_row_id: Some(41),
            lsn: 0,
        };

        let encoded = encode_row_record(&row).expect("encode should work");
        let decoded = decode_row_record(&encoded).expect("decode should work");
        assert_eq!(decoded, row);
    }

    #[test]
    fn row_record_round_trip_without_optional_mvcc_fields() {
        let row = Row::new(7, vec!["1".to_string(), "bob".to_string()], 3, None);
        let encoded = encode_row_record(&row).expect("encode should work");
        let decoded = decode_row_record(&encoded).expect("decode should work");
        assert_eq!(decoded, row);
    }

    #[test]
    fn decode_rejects_truncated_record() {
        let error = decode_row_record(&[1, 2, 3]).expect_err("truncated record should fail");
        assert_eq!(error, RecordCodecError::Truncated);
    }
}
