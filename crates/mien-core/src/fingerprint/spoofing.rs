//! `FP-006`：`--disable-spoofing` 逐类关闭的实测效果。
//!
//! 判据是「逐类关闭后对应探针变化，其他类别不受影响」。前半句在真实内核上
//! 可以验证；后半句在这颗内核上**不完全成立** —— 关闭 canvas 会连带改变字体
//! 度量与 WebGL 读回，因为字体枚举经由 canvas 的 `measureText` 取尺寸。把这件事
//! 记成「canvas 污染了其它类别」是错的，正确的说法是「字体与 WebGL 的观测面
//! 与 canvas 共用测量层」。
//!
//! 本模块只做纯比对，不启动内核。

use serde_json::Value;

/// 一次逐类关闭的实测结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpoofingEffect {
    /// 被关闭的类别（`--disable-spoofing=<category>`）。
    pub category: String,
    /// 该类别对应的顶层探针键。
    pub probe_key: String,
    /// 该键是否真的变了。
    pub target_changed: bool,
    /// 除目标键外还变了的顶层键。
    pub collateral: Vec<String>,
    /// 变化是否全部可由已知耦合解释（共用测量层，或派生桶）。
    pub collateral_explained: bool,
}

impl SpoofingEffect {
    /// 判据前半句：对应探针必须变化。
    pub fn target_moved(&self) -> bool {
        self.target_changed
    }

    /// 判据后半句：其他类别不受影响。canvas 例外由共用测量层解释。
    pub fn isolates(&self) -> bool {
        self.collateral.is_empty() || self.collateral_explained
    }
}

/// 与 canvas 共用测量层的观测键。
///
/// 字体枚举走 `measureText`（canvas 上下文），WebGL 读回与 canvas 共用同一批
/// 绘制结果的哈希。关闭 canvas 仿真时这两处必然一起回到宿主值。
const CANVAS_COUPLED: &[&str] = &["fonts", "webgl", "derived"];

/// 派生桶：任何被伪装类别的变化都会反映进 `derived`，它本身不是一个独立观测面。
const DERIVED_BUCKET: &str = "derived";

/// 类别 → 顶层探针键。清单只接受 audio/canvas/gpu；font 与 clientrects 在
/// 这份 manifest 里没有验证过的目标效果。
pub const CATEGORY_PROBES: &[(&str, &str)] = &[
    ("audio", "audio"),
    ("canvas", "canvas"),
    ("gpu", "gpu"),
    ("font", "fonts"),
    ("clientrects", "clientRects"),
];

/// 比对基线与关闭某一类别的探针结果。
pub fn compare(category: &str, baseline: &Value, disabled: &Value) -> Option<SpoofingEffect> {
    let probe_key = CATEGORY_PROBES
        .iter()
        .find(|(name, _)| *name == category)
        .map(|(_, key)| *key)?;

    let mut changed = Vec::new();
    if let (Some(base), Some(other)) = (baseline.as_object(), disabled.as_object()) {
        let mut keys: Vec<&String> = base.keys().chain(other.keys()).collect();
        keys.sort();
        keys.dedup();
        for key in keys {
            if key == "collectedAt" {
                continue;
            }
            if base.get(key) != other.get(key) {
                changed.push(key.clone());
            }
        }
    }

    let target_changed = changed.iter().any(|key| key == probe_key);
    let collateral: Vec<String> = changed.into_iter().filter(|key| key != probe_key).collect();
    // 派生桶随任何类别变化，它不是一个独立观测面，所以不计入「牵动其他类别」。
    let collateral_explained = collateral.iter().all(|key| {
        key == DERIVED_BUCKET || (category == "canvas" && CANVAS_COUPLED.contains(&key.as_str()))
    });

    Some(SpoofingEffect {
        category: category.to_owned(),
        probe_key: probe_key.to_owned(),
        target_changed,
        collateral,
        collateral_explained,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evidence(name: &str) -> Value {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../docs/spikes/kernel/evidence")
            .join(format!("{name}.json"));
        let raw = std::fs::read_to_string(&path).expect("spike evidence");
        serde_json::from_str::<Value>(&raw).expect("evidence json")["result"].clone()
    }

    /// 判据前半句：audio 关闭必须让 audio 探针变化，且**不带**其它类别。
    #[test]
    fn closing_audio_moves_only_the_audio_probe() {
        let effect = compare("audio", &evidence("baseline"), &evidence("disable-audio"))
            .expect("audio is a known category");
        assert!(effect.target_moved(), "audio probe must change");
        assert!(
            effect.collateral.is_empty(),
            "closing audio must not disturb other traits, saw {:?}",
            effect.collateral
        );
        assert!(effect.isolates());
    }

    /// 判据后半句的边界：canvas 会连带 fonts/webgl，因为字体枚举走 `measureText`。
    /// 这不是「污染」，而是共用测量层；把它当缺陷会让人去修一个不存在的问题。
    #[test]
    fn closing_canvas_touches_the_shared_measurement_layer_only() {
        let effect = compare("canvas", &evidence("baseline"), &evidence("disable-canvas"))
            .expect("canvas is a known category");
        assert!(effect.target_moved());
        assert_eq!(
            effect.collateral,
            vec!["derived".to_owned(), "fonts".to_owned(), "webgl".to_owned()],
            "canvas shares the measurement layer with fonts and WebGL"
        );
        assert!(
            effect.collateral_explained,
            "every collateral key must be attributable to the shared measurement layer"
        );
        assert!(effect.isolates());
    }

    /// gpu 关闭只动 gpu 与派生桶。
    #[test]
    fn closing_gpu_moves_only_gpu_and_its_derived_bucket() {
        let effect = compare("gpu", &evidence("baseline"), &evidence("disable-gpu"))
            .expect("gpu is a known category");
        assert!(effect.target_moved());
        assert_eq!(effect.collateral, vec!["derived".to_owned()]);
        assert!(
            effect.isolates(),
            "only the derived bucket may follow gpu, saw {:?}",
            effect.collateral
        );
    }

    /// 这份 manifest 只验证 audio/canvas/gpu。`font` 关闭后没有任何变化，
    /// 与「未验证」一致；`clientrects` 却改了自己的探针 —— 说明内核接受这个
    /// 开关且有局部效果，但 manifest 没有把它列为已验证类别。两者要分开记。
    #[test]
    fn unverified_categories_are_reported_truthfully() {
        let font = compare("font", &evidence("baseline"), &evidence("disable-font"))
            .expect("known category name");
        assert!(
            !font.target_moved(),
            "font spoofing has no observed effect on this kernel"
        );

        let rects = compare(
            "clientrects",
            &evidence("baseline"),
            &evidence("disable-clientrects"),
        )
        .expect("known category name");
        assert!(
            rects.target_moved(),
            "clientrects does move its own probe, even though the manifest does not \
             list it as verified"
        );
        assert!(
            rects.isolates(),
            "clientrects must not disturb anything but its own probe, saw {:?}",
            rects.collateral
        );
    }
}
