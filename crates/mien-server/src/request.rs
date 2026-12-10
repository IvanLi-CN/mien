//! 共享请求输入处理：查询串解码与授权断言映射。
//!
//! 查询串按 `&` 分段、只做一次百分号解码；重复参数与非法转义都是 422。端点再用
//! 有序 map 做「未知参数」检查，各自只声明自己的白名单。

use std::collections::BTreeMap;

use axum::http::Uri;

use crate::auth::Principal;
use crate::profiles::ApiError;

/// 解析查询串；重复名、非法转义与非 UTF-8 都是 `422 VALIDATION_FAILED`。
pub(crate) fn query_map(uri: &Uri) -> Result<BTreeMap<String, String>, ApiError> {
    let mut out = BTreeMap::new();
    if let Some(query) = uri.query() {
        for pair in query.split('&') {
            if pair.is_empty() {
                continue;
            }
            let (name, value) = pair.split_once('=').unwrap_or((pair, ""));
            let name = percent_decode(name)?;
            let value = percent_decode(value)?;
            if out.insert(name.clone(), value).is_some() {
                return Err(ApiError::validation(&name, "is repeated"));
            }
        }
    }
    Ok(out)
}

fn percent_decode(raw: &str) -> Result<String, ApiError> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%' => {
                let high = *bytes
                    .get(index + 1)
                    .ok_or_else(|| ApiError::validation("query", "has an invalid escape"))?;
                let low = *bytes
                    .get(index + 2)
                    .ok_or_else(|| ApiError::validation("query", "has an invalid escape"))?;
                out.push((hex_digit(high)? << 4) | hex_digit(low)?);
                index += 3;
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            other => {
                out.push(other);
                index += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| ApiError::validation("query", "is not valid UTF-8"))
}

fn hex_digit(byte: u8) -> Result<u8, ApiError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(ApiError::validation("query", "has an invalid escape")),
    }
}

/// 授权断言；在资源查询与输入校验之前执行（`REQ-API-003`）。
pub(crate) fn require_scope(principal: &Principal, scope: &str) -> Result<(), ApiError> {
    principal.require_scope(scope).map_err(|error| ApiError {
        status: error.status,
        code: error.code,
        message: error.message.to_owned(),
        retryable: error.retryable,
        details: error.details,
    })
}
