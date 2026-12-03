//! `REQ-FP-016`：把探针可观测特征按 explicit / derived / host-bound 三类归因。
//!
//! 判据要的不是「报告一个差异率」，而是**归因不许错**：宿主绑定的字段跨种子
//! 本来就会变（字体约束不同、`screen.*` 随显示器），把它算进跨种子差异率会
//! 把宿主噪声报成规格失败；反过来，把显式字段当成宿主绑定，用户会以为换个
//! 种子就能改变它。
//!
//! 这里只做纯函数归因：给定探针结果、规格与清单，判断每一类落在哪。真实探针
//! 采集在内核侧，本模块不启动进程。

use std::collections::BTreeSet;

use super::spec::FingerprintSpec;

/// 一个可观测特征的归因类别。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TraitClass {
    /// 由规格直接决定，内核据此改写；跨种子必然变化。
    Explicit,
    /// 由种子派生，同一内核与同一批种子可复现。
    Derived,
    /// 受宿主显示、字体或图形栈影响，产品不能可靠伪造。
    HostBound,
}

impl TraitClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Explicit => "explicit",
            Self::Derived => "derived",
            Self::HostBound => "host-bound",
        }
    }

    /// 是否参与「跨种子差异率」。宿主绑定字段永远不参与 —— 这是判据的硬约束。
    pub const fn counts_toward_seed_difference(self) -> bool {
        !matches!(self, Self::HostBound)
    }
}

/// 探针结果里被观测到的特征，按探针输出的键名给出。
///
/// 只列出归因需要的顶层键；未列出的键视为未知，不计入任何类别的统计。
pub const OBSERVED_TRAITS: &[&str] = &[
    // explicit：规格直接决定
    "userAgent",
    "uaCh",
    "platform",
    "language",
    "languages",
    "timezone",
    "hardwareConcurrency",
    "webdriver",
    // derived：种子派生（清单 seed_derived 声明）
    "canvas",
    "audio",
    "webgl",
    "deviceMemory",
    "gpu",
    "clientRects",
    // host-bound：宿主决定
    "screen",
    "devicePixelRatio",
    "fonts",
    "plugins",
    "outerWidth",
    "outerHeight",
    "innerWidth",
    "innerHeight",
    "maxTouchPoints",
    "rtc",
];

/// `REQ-FP-016` 点名的宿主绑定字段。清单只能**补充**，不能把这里的条目改判
/// 成其它类别 —— 否则一份错的清单就能让「插件随画像变化」重新变得“合法”。
pub const HOST_BOUND_TRAITS: &[&str] = &[
    "screen",
    "devicePixelRatio",
    "fonts",
    "plugins",
    "maxTouchPoints",
];

/// 由规格显式驱动的特征。
const EXPLICIT_TRAITS: &[&str] = &[
    "userAgent",
    "uaCh",
    "platform",
    "language",
    "languages",
    "timezone",
    "hardwareConcurrency",
    "webdriver",
];

/// 判据点名的派生 trait，清单的 `seed_derived` 会并入。
///
/// 探针输出的键（`gpu`、`deviceMemory`）与清单里的名字（`gpu_model`、
/// `device_memory`）不是同一套拼法，两边都要认，否则同一类事实会一半归进
/// 派生、一半落进未分类。
const BASE_DERIVED_TRAITS: &[&str] = &[
    "canvas",
    "audio",
    "webgl",
    "gpu",
    "gpu_model",
    "deviceMemory",
    "device_memory",
];

/// 归因一个观测特征。
///
/// 优先级：宿主绑定 > 显式 > 派生 > 未知。这个顺序不是随意的：宿主绑定必须是
/// 硬底线，任何清单或规格都不能把它翻走。
pub fn classify(trait_name: &str, manifest_seed_derived: &[String]) -> Option<TraitClass> {
    if HOST_BOUND_TRAITS.contains(&trait_name) {
        return Some(TraitClass::HostBound);
    }
    if EXPLICIT_TRAITS.contains(&trait_name) {
        return Some(TraitClass::Explicit);
    }
    if BASE_DERIVED_TRAITS.contains(&trait_name)
        || manifest_seed_derived
            .iter()
            .any(|entry| entry == trait_name)
    {
        return Some(TraitClass::Derived);
    }
    None
}

/// 一次归因的完整结论。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classification {
    /// 按类别列出的特征名，已排序去重。
    pub explicit: Vec<String>,
    pub derived: Vec<String>,
    pub host_bound: Vec<String>,
    /// 探针给出但归不进三类的键；不参与任何统计。
    pub unclassified: Vec<String>,
}

impl Classification {
    pub fn class_of(&self, trait_name: &str) -> Option<TraitClass> {
        if self.host_bound.iter().any(|entry| entry == trait_name) {
            return Some(TraitClass::HostBound);
        }
        if self.explicit.iter().any(|entry| entry == trait_name) {
            return Some(TraitClass::Explicit);
        }
        if self.derived.iter().any(|entry| entry == trait_name) {
            return Some(TraitClass::Derived);
        }
        None
    }

    /// 判据要求：`navigator.plugins`/`mimeTypes` 必须被记为 host-bound。
    ///
    /// 这条单独存在是因为它是最容易被漏掉、也最容易被当成「画像的一部分」来
    /// 宣传的一项。
    pub fn plugins_are_host_bound(&self) -> bool {
        self.class_of("plugins") == Some(TraitClass::HostBound)
    }
}

/// 对探针结果的键集合做归因。
pub fn classify_observed<'a, I>(
    observed: I,
    spec: &FingerprintSpec,
    manifest_seed_derived: &[String],
) -> Classification
where
    I: IntoIterator<Item = &'a str>,
{
    let mut explicit = BTreeSet::new();
    let mut derived = BTreeSet::new();
    let mut host_bound = BTreeSet::new();
    let mut unclassified = BTreeSet::new();

    // 清单之外，规格本身也说明了哪些是种子派生：`spoof` 里出现的类别一定是
    // 被仿真的（因此是派生），不该被当成宿主值。
    let spec_derived: Vec<String> = spec
        .spoof
        .as_ref()
        .map(|spoof| {
            [
                ("font", spoof.font),
                ("audio", spoof.audio),
                ("canvas", spoof.canvas),
                ("clientrects", spoof.clientrects),
                ("gpu", spoof.gpu),
            ]
            .into_iter()
            .filter(|(_, value)| value.is_some())
            .map(|(category, _)| category.to_owned())
            .collect()
        })
        .unwrap_or_default();

    // 探针输出的 `derived` 桶与 `seed_derived` 是同一类事实的两种写法。
    let mut seed_derived: Vec<String> = manifest_seed_derived.to_vec();
    for entry in &spec_derived {
        if !seed_derived.contains(entry) {
            seed_derived.push(entry.clone());
        }
    }

    for name in observed {
        match classify(name, &seed_derived) {
            Some(TraitClass::Explicit) => {
                explicit.insert(name.to_owned());
            }
            Some(TraitClass::Derived) => {
                derived.insert(name.to_owned());
            }
            Some(TraitClass::HostBound) => {
                host_bound.insert(name.to_owned());
            }
            None => {
                unclassified.insert(name.to_owned());
            }
        }
    }

    Classification {
        explicit: explicit.into_iter().collect(),
        derived: derived.into_iter().collect(),
        host_bound: host_bound.into_iter().collect(),
        unclassified: unclassified.into_iter().collect(),
    }
}

/// 跨种子差异率的分母：只数参与统计的特征。
///
/// 判据要求宿主绑定字段不计入；这里把「哪些键参与」也一并算出来，避免调用方
/// 各自实现时悄悄把 `plugins` 算进去。
pub fn seed_difference_denominator(classification: &Classification) -> usize {
    classification
        .explicit
        .iter()
        .chain(classification.derived.iter())
        .count()
}

/// 一次跨种子比较里，因宿主绑定而被排除的键。
pub fn excluded_from_seed_difference(classification: &Classification) -> Vec<String> {
    classification.host_bound.clone()
}

/// `FP-007`：把宿主绑定字段连同宿主实测值一起记录下来。
///
/// 判据要「按宿主记录并标记」—— 只记类别不够，报告里得能看见宿主实际给出
/// 了什么（4000×3000 的显示器与 1280×720 的显示器不该报同一个结果）。这里
/// 从探针输出里挑出宿主绑定键，原样保留其值，并注明它们不受规格控制。
pub fn record_host_bound(probe: &serde_json::Value, seed_derived: &[String]) -> HostBoundRecord {
    use serde_json::Map;

    let mut fields = Map::new();
    if let Some(object) = probe.as_object() {
        for (key, value) in object {
            if classify(key, seed_derived) == Some(TraitClass::HostBound) {
                fields.insert(key.clone(), value.clone());
            }
        }
    }
    HostBoundRecord {
        // 判据点名的四类：屏幕、DPR、色深、字体。色深是 `screen.colorDepth`
        // 的子键，所以在 `screen` 里一并记下，不单独开一栏。
        screen: fields.get("screen").cloned(),
        device_pixel_ratio: fields.get("devicePixelRatio").cloned(),
        fonts: fields.get("fonts").cloned(),
        plugins: fields.get("plugins").cloned(),
        all: serde_json::Value::Object(fields),
    }
}

/// 一次探针得到的宿主绑定字段记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostBoundRecord {
    /// `screen.*`，含 `colorDepth`/`pixelDepth`。
    pub screen: Option<serde_json::Value>,
    pub device_pixel_ratio: Option<serde_json::Value>,
    pub fonts: Option<serde_json::Value>,
    /// `navigator.plugins`；`FP-013` 要求它始终被记为 host-bound。
    pub plugins: Option<serde_json::Value>,
    /// 其余被归为宿主绑定的键（`innerWidth`、`rtc` 等）。
    pub all: serde_json::Value,
}

impl HostBoundRecord {
    /// 判据要求这四类必须都记下来；缺一项就说明探针没跑到或归因漏了。
    pub fn has_the_four_named_fields(&self) -> bool {
        self.screen
            .as_ref()
            .is_some_and(|screen| screen.get("colorDepth").is_some())
            && self.device_pixel_ratio.is_some()
            && self.fonts.is_some()
            && self.plugins.is_some()
    }

    /// 色深：判据点名要记录，取自 `screen.colorDepth`。
    pub fn color_depth(&self) -> Option<u64> {
        self.screen.as_ref()?.get("colorDepth")?.as_u64()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fingerprint::spec::{FingerprintSpec, Platform};

    fn seed_derived() -> Vec<String> {
        ["canvas", "audio", "webgl", "device_memory", "gpu_model"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    #[test]
    fn probe_output_is_split_into_the_three_classes() {
        let spec = FingerprintSpec::fresh(Platform::Macos).expect("fresh spec");
        let observed = [
            "userAgent",
            "screen",
            "devicePixelRatio",
            "fonts",
            "plugins",
            "canvas",
            "audio",
            "gpu",
            "collectedAt",
        ];
        let classification = classify_observed(observed, &spec, &seed_derived());

        assert!(classification.explicit.contains(&"userAgent".to_owned()));
        assert!(classification.derived.contains(&"canvas".to_owned()));
        assert!(classification.derived.contains(&"gpu".to_owned()));
        assert!(classification.host_bound.contains(&"screen".to_owned()));
        assert!(
            classification
                .host_bound
                .contains(&"devicePixelRatio".to_owned())
        );
        assert!(classification.host_bound.contains(&"fonts".to_owned()));
        assert_eq!(
            classification.unclassified,
            vec!["collectedAt".to_owned()],
            "an unknown key must not be guessed into one of the three classes"
        );
    }

    /// 判据的硬约束：插件字段必须是 host-bound，且不进跨种子差异率。
    #[test]
    fn plugins_never_count_toward_the_seed_difference_rate() {
        let spec = FingerprintSpec::fresh(Platform::Macos).expect("fresh spec");
        let observed = ["plugins", "canvas", "userAgent"];
        let classification = classify_observed(observed, &spec, &seed_derived());

        assert!(classification.plugins_are_host_bound());
        assert_eq!(
            classification.class_of("plugins"),
            Some(TraitClass::HostBound)
        );
        // 分母只含 userAgent 与 canvas；plugins 被排除。
        assert_eq!(seed_difference_denominator(&classification), 2);
        assert_eq!(
            excluded_from_seed_difference(&classification),
            vec!["plugins".to_owned()]
        );
        assert!(!TraitClass::HostBound.counts_toward_seed_difference());
    }

    /// 一份错的清单不能把宿主绑定字段翻成派生或显式。
    #[test]
    fn a_manifest_cannot_reclassify_a_host_bound_trait() {
        let spec = FingerprintSpec::fresh(Platform::Macos).expect("fresh spec");
        // 恶意/错误的清单把 plugins 声明成 seed_derived。
        let lying: Vec<String> = vec!["plugins".to_owned(), "canvas".to_owned()];
        assert_eq!(
            classify("plugins", &lying),
            Some(TraitClass::HostBound),
            "host-bound must win over the manifest"
        );

        let classification = classify_observed(["plugins"], &spec, &lying);
        assert_eq!(
            classification.class_of("plugins"),
            Some(TraitClass::HostBound)
        );
        assert_eq!(seed_difference_denominator(&classification), 0);
    }

    /// 用**真实发布清单**跑一遍归因：`FP-013` 的「UI 与报告标注一致」在这里
    /// 落地。清单改坏、或有天把 `plugins` 从宿主绑定里挪走，这条会先失败。
    #[test]
    fn the_shipped_manifest_classifies_plugin_fields_as_host_bound() {
        let manifest = crate::fingerprint::load_pinned_manifest().expect("pinned manifest");
        let classification = classify_observed(
            OBSERVED_TRAITS.iter().copied(),
            &FingerprintSpec::fresh(Platform::Macos).expect("fresh spec"),
            &manifest.seed_derived,
        );

        // REQ-FP-016 点名的五项必须都在 host-bound 里。
        for name in HOST_BOUND_TRAITS {
            assert_eq!(
                classification.class_of(name),
                Some(TraitClass::HostBound),
                "{name} must be host-bound, got {:?}",
                classification.class_of(name)
            );
        }
        assert!(classification.plugins_are_host_bound());

        // 插件不得出现在跨种子差异率的键集合里。
        assert!(
            !classification
                .explicit
                .iter()
                .chain(classification.derived.iter())
                .any(|entry| entry == "plugins"),
            "plugins must not count toward the seed difference rate"
        );

        // 清单声明的 seed_derived 仍然落进 derived。
        //
        // 两套命名并存：清单写 `device_memory`/`gpu_model`（snake），探针写
        // `deviceMemory`/`gpu`（camel / 短名）。清单条目必须先经过
        // `classify` 才归属，因此这里按同一套别名判定。
        for name in &manifest.seed_derived {
            assert_eq!(
                classify(name, &manifest.seed_derived),
                Some(TraitClass::Derived),
                "manifest seed_derived entry {name} must stay derived"
            );
        }
    }

    /// `FP-007`：从真实尖刺证据里读出四类宿主字段，包含色深，并标出类别。
    #[test]
    fn the_spike_evidence_records_the_four_host_bound_fields() {
        // 用仓库里已有的探针证据，而不是另造一份形状：形状漂移会先在这里暴露。
        let probe: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../docs/spikes/kernel/evidence/seed-1001-a.json"
        ))
        .expect("spike evidence");
        let result = &probe["result"];
        let manifest = crate::fingerprint::load_pinned_manifest().expect("pinned manifest");

        let record = record_host_bound(result, &manifest.seed_derived);
        assert!(
            record.has_the_four_named_fields(),
            "screen (with colorDepth), devicePixelRatio, fonts and plugins must all be recorded"
        );
        assert_eq!(
            record.color_depth(),
            Some(24),
            "colour depth comes from screen.colorDepth"
        );
        assert_eq!(
            record
                .device_pixel_ratio
                .as_ref()
                .and_then(|value| value.as_f64()),
            Some(1.0),
            "device pixel ratio is recorded as observed, not as a claim"
        );
        // 字体枚举记录的是宿主集合：可读、非空。
        assert!(
            record
                .fonts
                .as_ref()
                .and_then(|fonts| fonts.as_object())
                .is_some_and(|fonts| !fonts.is_empty()),
            "font enumeration must be recorded"
        );
        // 插件面同样记录，且归因是宿主绑定。
        assert!(
            record
                .plugins
                .as_ref()
                .is_some_and(|plugins| plugins.is_array()),
            "navigator.plugins must be recorded as a list"
        );
    }

    /// 规格里显式启用的 spoof 类别属于派生，不是宿主值。
    #[test]
    fn spoofed_categories_are_derived_even_without_a_manifest_entry() {
        use crate::fingerprint::spec::Spoof;

        let mut spec = FingerprintSpec::fresh(Platform::Macos).expect("fresh spec");
        spec.spoof = Some(Spoof {
            canvas: Some(true),
            audio: Some(true),
            ..Spoof::default()
        });
        // 清单不声明任何 seed_derived，归因仍应认出 canvas/audio。
        let classification = classify_observed(["canvas", "audio"], &spec, &[]);
        assert_eq!(classification.class_of("canvas"), Some(TraitClass::Derived));
        assert_eq!(classification.class_of("audio"), Some(TraitClass::Derived));
    }
}
