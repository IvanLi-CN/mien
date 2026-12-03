//! `FP-009`：canvas / WebGL 子区域读回与完整读回的差异记录。
//!
//! 判据要的不是「两者相等」，而是**差异被记录、且不崩溃**。指纹内核在子区域
//! 读回上会与完整读回不同（`#98`、`#99` 记录的已知缺陷），把这种差异当成规格
//! 失败是错的；把它悄悄抹平更错 —— 报告里必须看得见「读回不同，原因归给内核」。
//!
//! 这里只做纯判定，不驱动内核。

use serde_json::Value;

/// 一次读回比较的结论。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadbackVerdict {
    /// 子区域与完整读回一致。
    Identical,
    /// 有差异，且差异被如实记录 —— 这是正常的（见内核已知缺陷）。
    Differs,
    /// 探针拿到了错误（例如 `getImageData` 抛异常、`readPixels` 失败）。
    /// 判据要求记录它，不能被当成 `Identical` 或 `Differs`。
    Unreadable,
}

impl ReadbackVerdict {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Identical => "identical",
            Self::Differs => "differs",
            Self::Unreadable => "unreadable",
        }
    }

    /// 差异是否必须归给内核、而不是规格。`Differs` 与 `Unreadable` 都是。
    pub const fn attributes_to_kernel(self) -> bool {
        !matches!(self, Self::Identical)
    }
}

/// 一次读回比较的记录。保留两侧的摘要，使「差异」可复核而不是一句断言。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadbackRecord {
    pub verdict: ReadbackVerdict,
    /// 完整读回的摘要（canvas 的 `fullHash`）。
    pub full: Option<String>,
    /// 子区域读回的摘要（`subRegionHash`）。
    pub sub_region: Option<String>,
    /// 探针报出的错误原文；`Unreadable` 时非空。
    pub error: Option<String>,
}

impl ReadbackRecord {
    /// 记录两侧摘要与探针自报的 `subRegionMatchesFull`。
    ///
    /// 三者不一致时以**探针自报**为准：它是在同一进程里比较同一批字节得出的，
    /// 比事后比对两个摘要更直接。摘要只用于让报告可复核。
    pub fn from_canvas(canvas: &Value) -> Self {
        let error = canvas
            .get("subRegion")
            .and_then(|region| region.get("error"));
        let error = error.and_then(|value| value.as_str()).map(str::to_owned);
        let full = canvas
            .get("fullHash")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let sub_region = canvas
            .get("subRegionHash")
            .and_then(Value::as_str)
            .map(str::to_owned);

        let verdict = if error.is_some() {
            ReadbackVerdict::Unreadable
        } else {
            match canvas.get("subRegionMatchesFull").and_then(Value::as_bool) {
                Some(true) => ReadbackVerdict::Identical,
                Some(false) => ReadbackVerdict::Differs,
                // 没有自报结果也没有错误：探针没测到，不能猜成 Identical。
                None => ReadbackVerdict::Unreadable,
            }
        };

        Self {
            verdict,
            full,
            sub_region,
            error,
        }
    }

    /// WebGL 的 1x1 与 8x8 读回比较（`#99`）。
    pub fn from_webgl(webgl: &Value) -> Self {
        let comparison = webgl.get("readbackComparison");
        let verdict = match comparison.and_then(|value| value.get("firstPixelMatches")) {
            Some(Value::Bool(true)) => ReadbackVerdict::Identical,
            Some(Value::Bool(false)) => ReadbackVerdict::Differs,
            _ => ReadbackVerdict::Unreadable,
        };
        Self {
            verdict,
            full: comparison
                .and_then(|value| value.get("oneByOne"))
                .map(Value::to_string),
            sub_region: comparison
                .and_then(|value| value.get("firstEightByEightPixel"))
                .map(Value::to_string),
            error: None,
        }
    }

    /// 判据要求不崩溃：记录存在即说明探针返回了结构化结果而不是抛出。
    pub fn recorded(&self) -> bool {
        self.verdict != ReadbackVerdict::Unreadable || self.error.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(name: &str) -> Value {
        // 相对 crate 根，而不是源文件所在目录。
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/spikes/kernel/evidence")
            .join(name);
        let raw = std::fs::read_to_string(&path).expect("spike evidence");
        serde_json::from_str(&raw).expect("evidence json")
    }

    /// 判据的核心：差异被记录、且不崩溃。仓库证据里子区域与完整读回**不同**，
    /// 这正是要在报告里看见的东西。
    #[test]
    fn canvas_sub_region_difference_is_recorded_not_hidden() {
        let probe = evidence("seed-1001-a.json");
        let canvas = &probe["result"]["canvas"];
        let record = ReadbackRecord::from_canvas(canvas);

        assert_eq!(
            record.verdict,
            ReadbackVerdict::Differs,
            "the kernel reads a sub-region differently from the full surface; \
             pretending otherwise would hide a known defect"
        );
        assert!(record.verdict.attributes_to_kernel());
        assert!(
            record.recorded(),
            "a difference must still be a record, not a crash"
        );
        assert!(
            record.full.is_some() && record.sub_region.is_some(),
            "both digests must be kept so the difference can be re-checked"
        );
        assert_ne!(record.full, record.sub_region);
    }

    /// 同一批证据里 WebGL 的 1x1 与 8x8 首像素一致；这条必须与 canvas 的
    /// 结论分开，否则会让人以为所有读回都不一致。
    #[test]
    fn webgl_readback_is_compared_separately_from_canvas() {
        let probe = evidence("seed-1001-a.json");
        let webgl = &probe["result"]["webgl"];
        let record = ReadbackRecord::from_webgl(webgl);
        assert_eq!(record.verdict, ReadbackVerdict::Identical);
        assert!(!record.verdict.attributes_to_kernel());
        assert!(record.recorded());
    }

    /// 探针抛异常必须记成 `Unreadable`，不能被当成「一致」或「有差异」。
    #[test]
    fn an_unreadable_probe_is_not_mistaken_for_a_comparison() {
        let broken = serde_json::json!({
            "subRegion": { "error": "IndexSizeError: getImageData out of bounds" },
            "fullHash": "aa",
        });
        let record = ReadbackRecord::from_canvas(&broken);
        assert_eq!(record.verdict, ReadbackVerdict::Unreadable);
        assert!(
            record
                .error
                .as_deref()
                .is_some_and(|text| text.contains("IndexSizeError"))
        );
        assert!(record.recorded(), "an error is still a record");

        // 既没有自报结果也没有错误：同样不能猜成 Identical。
        let silent = serde_json::json!({ "fullHash": "aa" });
        assert_eq!(
            ReadbackRecord::from_canvas(&silent).verdict,
            ReadbackVerdict::Unreadable
        );
    }
}
