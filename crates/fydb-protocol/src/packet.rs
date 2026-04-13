use bytes::{BufMut, BytesMut};
use fydb_common::{FydbError, Result};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub sequence_id: u8,
    pub payload: Vec<u8>,
}

pub async fn read_packet<R>(reader: &mut R) -> Result<Packet>
where
    R: AsyncRead + Unpin,
{
    let mut header = [0_u8; 4];
    reader.read_exact(&mut header).await?;

    let payload_len =
        usize::from(header[0]) | (usize::from(header[1]) << 8) | (usize::from(header[2]) << 16);
    let sequence_id = header[3];

    if payload_len > 0x00ff_ffff {
        return Err(FydbError::Protocol(format!(
            "packet payload too large: {payload_len}"
        )));
    }

    let mut payload = vec![0_u8; payload_len];
    reader.read_exact(&mut payload).await?;

    Ok(Packet {
        sequence_id,
        payload,
    })
}

pub async fn write_packet<W>(writer: &mut W, sequence_id: u8, payload: &[u8]) -> Result<()>
where
    W: AsyncWrite + Unpin,
{
    if payload.len() > 0x00ff_ffff {
        return Err(FydbError::Protocol(format!(
            "packet payload too large: {}",
            payload.len()
        )));
    }

    let mut encoded = BytesMut::with_capacity(4 + payload.len());
    encoded.put_uint_le(payload.len() as u64, 3);
    encoded.put_u8(sequence_id);
    encoded.extend_from_slice(payload);

    writer.write_all(&encoded).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, duplex};

    use super::write_packet;

    #[tokio::test]
    async fn write_packet_prepends_mysql_header() {
        let (mut writer, mut reader) = duplex(32);

        write_packet(&mut writer, 7, &[1, 2, 3, 4])
            .await
            .expect("packet should encode");

        let mut buffer = [0_u8; 8];
        reader
            .read_exact(&mut buffer)
            .await
            .expect("reader should receive packet");

        assert_eq!(buffer[..4], [4, 0, 0, 7]);
        assert_eq!(buffer[4..], [1, 2, 3, 4]);
    }
}
