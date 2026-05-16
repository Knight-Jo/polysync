use serde::{Deserialize, Serialize};
use std::io;

use crate::model::{ShortID, VersionVector};

// ── Error type ──

#[derive(Debug, thiserror::Error)]
pub enum ProtocolError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid frame: {0}")]
    InvalidFrame(String),
}

// ── Message enum (3.1) ──

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type")]
pub enum Message {
    #[serde(rename = "hello")]
    Hello {
        device_id: String,
        name: String,
        version: String,
    },
    #[serde(rename = "hello_ok")]
    HelloOk {
        session: String,
        server_version: String,
    },
    #[serde(rename = "hello_err")]
    HelloErr { reason: String },
    #[serde(rename = "sync")]
    Sync(SyncMeta),
    #[serde(rename = "ping")]
    Ping,
    #[serde(rename = "pong")]
    Pong,
}

// ── SyncMeta (3.2) ──

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncMeta {
    pub folder: String,
    pub name: String,
    pub size: u64,
    pub hash: String,
    pub mtime: i64,
    pub version: VersionVector,
    pub modified_by: ShortID,
    pub deleted: bool,
}

// ── Frame writer (3.3) ──

/// Write a sync frame: `[4B meta_len BE][JSON metadata][8B data_len BE][file bytes]`
pub fn write_sync_frame<W: io::Write>(
    writer: &mut W,
    meta: &SyncMeta,
    data: &[u8],
) -> Result<(), ProtocolError> {
    let msg = Message::Sync(meta.clone());
    let json_bytes = serde_json::to_vec(&msg)?;
    let meta_len = json_bytes.len() as u32;
    let data_len = data.len() as u64;

    writer.write_all(&meta_len.to_be_bytes())?;
    writer.write_all(&json_bytes)?;
    writer.write_all(&data_len.to_be_bytes())?;
    writer.write_all(data)?;
    writer.flush()?;
    Ok(())
}

// ── Frame reader (3.4) ──

/// Read a sync frame. Returns `(SyncMeta, file_data)`.
pub fn read_sync_frame<R: io::Read>(reader: &mut R) -> Result<(SyncMeta, Vec<u8>), ProtocolError> {
    let mut buf = [0u8; 4];
    reader.read_exact(&mut buf)?;
    let meta_len = u32::from_be_bytes(buf) as usize;

    let mut json_bytes = vec![0u8; meta_len];
    reader.read_exact(&mut json_bytes)?;
    let msg: Message = serde_json::from_slice(&json_bytes)?;
    let meta = match msg {
        Message::Sync(m) => m,
        _ => return Err(ProtocolError::InvalidFrame("expected sync message".into())),
    };

    let mut buf = [0u8; 8];
    reader.read_exact(&mut buf)?;
    let data_len = u64::from_be_bytes(buf) as usize;

    let mut data = vec![0u8; data_len];
    reader.read_exact(&mut data)?;

    Ok((meta, data))
}

// ── Line messages (3.5) ──

/// Write a line-based message (Hello/Ping/Pong) as JSON + `\n`.
pub fn write_line<W: io::Write>(writer: &mut W, msg: &Message) -> Result<(), ProtocolError> {
    let mut json = serde_json::to_vec(msg)?;
    json.push(b'\n');
    writer.write_all(&json)?;
    writer.flush()?;
    Ok(())
}

/// Read a line-based message terminated by `\n`.
pub fn read_line<R: io::BufRead>(reader: &mut R) -> Result<Message, ProtocolError> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if line.trim().is_empty() {
        return Err(ProtocolError::InvalidFrame("empty message".into()));
    }
    Ok(serde_json::from_str(line.trim())?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufReader, Cursor};

    fn make_meta() -> SyncMeta {
        let mut version = VersionVector::new();
        version.increment(ShortID::new(0xABCD));
        SyncMeta {
            folder: "Documents".into(),
            name: "projects/report.pdf".into(),
            size: 123456,
            hash: "d4e5f6a7b8c9...".into(),
            mtime: 1715600000,
            version,
            modified_by: ShortID::new(0xABCD),
            deleted: false,
        }
    }

    // ── 3.1: Message serialization roundtrip ──

    #[test]
    fn hello_serde_roundtrip() {
        let msg = Message::Hello {
            device_id: "abc123def456".into(),
            name: "laptop".into(),
            version: "0.1.0".into(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains(r#""type":"hello""#));
        assert!(json.contains(r#""device_id":"abc123def456""#));
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn hello_ok_serde_roundtrip() {
        let msg = Message::HelloOk {
            session: "sess-001".into(),
            server_version: "0.1.0".into(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains(r#""type":"hello_ok""#));
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn hello_err_serde_roundtrip() {
        let msg = Message::HelloErr {
            reason: "device not authorized".into(),
        };
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains(r#""type":"hello_err""#));
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn ping_serde_roundtrip() {
        let msg = Message::Ping;
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(json, r#"{"type":"ping"}"#);
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn pong_serde_roundtrip() {
        let msg = Message::Pong;
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(json, r#"{"type":"pong"}"#);
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn sync_message_serde_roundtrip() {
        let meta = make_meta();
        let msg = Message::Sync(meta.clone());
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains(r#""type":"sync""#));
        assert!(json.contains(r#""folder":"Documents""#));
        assert!(json.contains(r#""deleted":false"#));
        let back: Message = serde_json::from_str(&json).unwrap();
        assert_eq!(msg, back);
    }

    // ── 3.2: SyncMeta JSON format ──

    #[test]
    fn sync_meta_matches_spec_format() {
        let meta = make_meta();
        let msg = Message::Sync(meta);
        let json = serde_json::to_string(&msg).unwrap();

        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed["type"], "sync");
        assert_eq!(parsed["folder"], "Documents");
        assert_eq!(parsed["name"], "projects/report.pdf");
        assert_eq!(parsed["size"], 123456);
        assert_eq!(parsed["mtime"], 1715600000);
        assert_eq!(parsed["deleted"], false);
        assert!(parsed["version"].is_object());
        assert!(parsed["modified_by"].is_string());
    }

    #[test]
    fn sync_meta_deleted_true() {
        let meta = SyncMeta {
            folder: "Docs".into(),
            name: "old.txt".into(),
            size: 0,
            hash: String::new(),
            mtime: 0,
            version: VersionVector::new(),
            modified_by: ShortID::new(1),
            deleted: true,
        };
        let msg = Message::Sync(meta);
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.contains(r#""deleted":true"#));
    }

    // ── 3.3: FrameWriter ──

    #[test]
    fn write_sync_frame_produces_correct_format() {
        let meta = make_meta();
        let file_data = b"hello world";
        let mut buf = Vec::new();

        write_sync_frame(&mut buf, &meta, file_data).unwrap();

        // Parse manually: first 4 bytes = meta_len (u32 BE)
        let meta_len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let json_bytes = &buf[4..4 + meta_len];
        let msg: Message = serde_json::from_slice(json_bytes).unwrap();
        match msg {
            Message::Sync(ref m) => assert_eq!(m, &meta),
            _ => panic!("expected sync"),
        }
        let data_offset = 4 + meta_len;
        let data_len = u64::from_be_bytes([
            buf[data_offset],
            buf[data_offset + 1],
            buf[data_offset + 2],
            buf[data_offset + 3],
            buf[data_offset + 4],
            buf[data_offset + 5],
            buf[data_offset + 6],
            buf[data_offset + 7],
        ]) as usize;
        assert_eq!(data_len, file_data.len());
        assert_eq!(&buf[data_offset + 8..], file_data);
    }

    #[test]
    fn write_sync_frame_zero_data() {
        let meta = make_meta();
        let mut buf = Vec::new();
        write_sync_frame(&mut buf, &meta, &[]).unwrap();

        let meta_len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
        let data_offset = 4 + meta_len;
        let data_len = u64::from_be_bytes([
            buf[data_offset],
            buf[data_offset + 1],
            buf[data_offset + 2],
            buf[data_offset + 3],
            buf[data_offset + 4],
            buf[data_offset + 5],
            buf[data_offset + 6],
            buf[data_offset + 7],
        ]);
        assert_eq!(data_len, 0);
    }

    // ── 3.4: FrameReader ──

    #[test]
    fn read_sync_frame_roundtrip() {
        let meta = make_meta();
        let file_data = vec![0xAA; 1024];
        let mut buf = Vec::new();
        write_sync_frame(&mut buf, &meta, &file_data).unwrap();

        let mut cursor = Cursor::new(buf);
        let (read_meta, read_data) = read_sync_frame(&mut cursor).unwrap();

        assert_eq!(read_meta, meta);
        assert_eq!(read_data, file_data);
    }

    #[test]
    fn read_sync_frame_empty_data() {
        let meta = make_meta();
        let mut buf = Vec::new();
        write_sync_frame(&mut buf, &meta, &[]).unwrap();

        let mut cursor = Cursor::new(buf);
        let (_, data) = read_sync_frame(&mut cursor).unwrap();
        assert!(data.is_empty());
    }

    #[test]
    fn read_sync_frame_truncated_meta_len() {
        let mut cursor = Cursor::new(vec![0x00, 0x01]);
        let result = read_sync_frame(&mut cursor);
        assert!(result.is_err());
    }

    #[test]
    fn read_sync_frame_truncated_json() {
        let meta_len = 100u32.to_be_bytes();
        let mut buf = Vec::from(meta_len);
        buf.extend(b"short"); // Not 100 bytes
        let mut cursor = Cursor::new(buf);
        let result = read_sync_frame(&mut cursor);
        assert!(result.is_err());
    }

    // ── 3.5: Line messages ──

    #[test]
    fn write_and_read_hello() {
        let msg = Message::Hello {
            device_id: "abc".into(),
            name: "test".into(),
            version: "0.1.0".into(),
        };
        let mut buf = Vec::new();
        write_line(&mut buf, &msg).unwrap();

        let mut reader = BufReader::new(Cursor::new(buf));
        let back = read_line(&mut reader).unwrap();
        assert_eq!(msg, back);
    }

    #[test]
    fn write_and_read_ping_pong() {
        for msg in [Message::Ping, Message::Pong] {
            let mut buf = Vec::new();
            write_line(&mut buf, &msg).unwrap();

            let mut reader = BufReader::new(Cursor::new(buf));
            let back = read_line(&mut reader).unwrap();
            assert_eq!(msg, back);
        }
    }

    #[test]
    fn read_line_rejects_empty() {
        let mut reader = BufReader::new(Cursor::new(b"\n"));
        let result = read_line(&mut reader);
        assert!(result.is_err());
    }

    #[test]
    fn read_line_handles_trailing_newline() {
        let msg = Message::Ping;
        let mut buf = Vec::new();
        write_line(&mut buf, &msg).unwrap();

        let mut reader = BufReader::new(Cursor::new(buf));
        let back = read_line(&mut reader).unwrap();
        assert_eq!(msg, back);
    }
}
