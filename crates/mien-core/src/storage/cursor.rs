//! 分页游标的编码与解码。
//!
//! 契约里游标是不透明字符串（`hex(key \x1f id)`）；服务端与桌面端必须生成
//! 同一种编码，否则同一个界面在两个宿主上翻页行为不同。这里只做纯字节编解码，
//! 校验（ULID 形态、长度上限）留给调用方，因为档案与审计的标识形态判据不同。

/// 键与决胜键之间的分隔符；不可出现在键里，故用单元分隔符。
pub const SEPARATOR: u8 = 0x1f;

/// 游标文本的字节上限；超出直接判为畸形，避免按超长输入解码。
pub const MAX_LEN: usize = 512;

/// 编码：`hex(key \x1f id)`。
pub fn encode(key: &str, id: &str) -> String {
    let mut bytes = Vec::with_capacity(key.len() + id.len() + 1);
    bytes.extend_from_slice(key.as_bytes());
    bytes.push(SEPARATOR);
    bytes.extend_from_slice(id.as_bytes());
    hex_encode(&bytes)
}

/// 解码结果：键与决胜键。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parts {
    pub key: String,
    pub id: String,
}

/// 解码；畸形（空、超长、非十六进制、无分隔符、任一段为空）返回 `None`。
pub fn decode(text: &str) -> Option<Parts> {
    if text.is_empty() || text.len() > MAX_LEN {
        return None;
    }
    let bytes = hex_decode(text)?;
    let text = String::from_utf8(bytes).ok()?;
    let (key, id) = text.split_once(SEPARATOR as char)?;
    if key.is_empty() || id.is_empty() {
        return None;
    }
    Some(Parts {
        key: key.to_owned(),
        id: id.to_owned(),
    })
}

/// 小写十六进制编码。
pub fn hex_encode(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

/// 十六进制解码；奇数长度或非法字符返回 `None`。
pub fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if text.len() % 2 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(text.len() / 2);
    for pair in text.as_bytes().chunks_exact(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        out.push(((high << 4) | low) as u8);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_a_key_and_id() {
        let encoded = encode("2026-12-02T00:00:00Z", "01ABC");
        let parts = decode(&encoded).expect("valid cursor");
        assert_eq!(parts.key, "2026-12-02T00:00:00Z");
        assert_eq!(parts.id, "01ABC");
    }

    #[test]
    fn rejects_malformed_input() {
        let mut no_separator = Vec::new();
        no_separator.extend_from_slice(b"abc");
        for bad in [
            String::new(),
            "zz".to_owned(),
            "abc".to_owned(),
            hex_encode(&no_separator),
        ] {
            assert!(decode(&bad).is_none(), "{bad:?}");
        }
    }
}
