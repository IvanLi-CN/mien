//! 不透明分页游标：`hex(排序键 0x1f 主键)`。
//!
//! `REQ-API-009` 要求游标携带完整排序位置。档案列表的排序键随 `sort` 变化，审计
//! 列表的排序键是 `created_at`；两者都复用这一个编解码，游标在传输层始终不透明。

use mien_core::domain::profile::ProfileId;

use crate::profiles::{hex_decode, hex_encode};

/// 排序键与决胜键之间的分隔符；十六进制文本里不会自然出现。
const SEPARATOR: u8 = 0x1f;
/// 游标原文上限，防止任意超长输入参与解码。
const MAX_LEN: usize = 512;

/// 已解码的游标：上一页最后一行的排序键与标识。
#[derive(Debug, Clone)]
pub struct Cursor {
    pub key: String,
    pub id: String,
}

impl Cursor {
    /// 编码为传输用文本。
    pub fn encode(&self) -> String {
        let mut bytes = Vec::with_capacity(self.key.len() + self.id.len() + 1);
        bytes.extend_from_slice(self.key.as_bytes());
        bytes.push(SEPARATOR);
        bytes.extend_from_slice(self.id.as_bytes());
        hex_encode(&bytes)
    }

    /// 解码；结构不合法或标识不是 ULID 时返回 `None`。
    pub fn decode(text: &str) -> Option<Self> {
        if text.is_empty() || text.len() > MAX_LEN {
            return None;
        }
        let bytes = hex_decode(text)?;
        let text = String::from_utf8(bytes).ok()?;
        let (key, id) = text.split_once(SEPARATOR as char)?;
        if key.is_empty() || !ProfileId::from_string(id).is_valid() {
            return None;
        }
        Some(Self {
            key: key.to_owned(),
            id: id.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trips_and_rejects_malformed_values() {
        let id = ProfileId::new().0;
        let cursor = Cursor {
            key: "2026-01-01T00:00:00.000Z".to_owned(),
            id: id.clone(),
        };
        let encoded = cursor.encode();
        let decoded = Cursor::decode(&encoded).expect("round trip");
        assert_eq!(decoded.key, cursor.key);
        assert_eq!(decoded.id, id);

        for text in ["", "zzzz", "abc", &hex_encode(b"only key")] {
            assert!(Cursor::decode(text).is_none(), "{text} must be rejected");
        }
        assert!(Cursor::decode(&hex_encode(b"key\x1fnot-a-ulid")).is_none());
    }
}
