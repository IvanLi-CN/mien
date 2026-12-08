//! 内核准入：两个版本的能力清单差异与准入判定。
//!
//! PRD-FR-053 要求内核或协议引擎升级前执行准入测试并展示差异。差异是数据，控制面
//! 把它渲染成"新增 / 移除 / 取值变化"的表格；判定是规则，只看一个方向：
//!
//! 候选版本可以增加能力，不能减少当前版本已经宣称支持的东西。删掉一个 flag、
//! 收紧允许取值、把 `network_controls` 降级、降低协议等级，都会让已有档案在迁移后
//! 启动被拒——那不是"差异"，是退化，必须在用户显式迁移之前拦住。相同版本因此只有
//! 空差异与 `Admit`。
//!
//! flag 取值按画像平台展开：清单声明 `per_platform_values` 时它对该 flag 是权威来源
//! 且压过 `values`（见 `docs/contracts/manifests/README.md` §2.1），所以两侧都先归一到
//! `windows`/`macos`/`linux` 三个平台再比较；三个平台得出同一结论时合并成一行
//! "all platforms"，否则逐平台给出。清单结构见
//! `docs/contracts/kernel-manifest.schema.json` 与
//! `docs/contracts/proxy-engine-manifest.schema.json`；安装记录里的 `manifest_json`
//! 列就是这里的输入（见 [`super::installs`]）。

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    error::{CoreError, ErrorCode},
    fingerprint::capability::{CapabilityManifest, NetworkDohMode, NetworkIpv6Mode},
};

/// 清单可以按画像平台声明取值的平台；schema 要求三者齐全。
const PERSONA_PLATFORMS: [&str; 3] = ["windows", "macos", "linux"];

/// 三个平台结论一致时差异行的作用域文本。
const ALL_PLATFORMS: &str = "all platforms";

/// 一个 flag 的能力：取值类型与按平台的允许取值。
///
/// 取值 `None` 表示清单没有限制该平台，即"形式合法即可"；从 `None` 变成集合是收紧，
/// 反过来是放宽。展开在构造时完成，比较因此只有一套语义。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct FlagCapability {
    pub value_type: Option<String>,
    /// 画像平台 → 允许取值；`None` 表示未限制。
    pub per_platform: BTreeMap<String, Option<BTreeSet<String>>>,
}

impl FlagCapability {
    fn from_spec(spec: &crate::fingerprint::capability::FlagSpec) -> Self {
        let per_platform = PERSONA_PLATFORMS
            .iter()
            .map(|platform| {
                // `per_platform_values` 存在时是权威来源，`values` 只作为缺省回退。
                let declared = spec
                    .per_platform_values
                    .get(*platform)
                    .filter(|list| !list.is_empty())
                    .or(if spec.values.is_empty() {
                        None
                    } else {
                        Some(&spec.values)
                    });
                let values = declared.map(|list| list.iter().map(canonical).collect());
                ((*platform).to_owned(), values)
            })
            .collect();
        Self {
            value_type: spec.value_type.clone(),
            per_platform,
        }
    }
}

/// 一个协议的能力：发布等级、传输与 TLS 模式。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProtocolCapability {
    pub tier: String,
    pub transports: BTreeSet<String>,
    pub tls_modes: BTreeSet<String>,
}

/// 一次升级可作为输入的能力集合；内核清单与协议引擎清单各自成一份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CapabilityProfile {
    pub label: String,
    pub platform: String,
    pub flags: BTreeMap<String, FlagCapability>,
    pub protocols: BTreeMap<String, ProtocolCapability>,
    /// 清单声明的能力控制，例如 `network.doh_mode` 与 `headless_chrome_ua_patch`。
    pub controls: BTreeMap<String, String>,
}

impl CapabilityProfile {
    /// 从内核能力清单构造；`label` 记录版本，供差异展示引用。
    #[must_use]
    pub fn from_kernel(manifest: &CapabilityManifest) -> Self {
        let flags = manifest
            .flags
            .iter()
            .map(|(name, spec)| (name.clone(), FlagCapability::from_spec(spec)))
            .collect();
        let controls = BTreeMap::from([
            (
                "network.doh_mode".to_owned(),
                match manifest.network_controls.doh_mode {
                    NetworkDohMode::Disabled => "disabled",
                    NetworkDohMode::Unsupported => "unsupported",
                }
                .to_owned(),
            ),
            (
                "network.ipv6_mode".to_owned(),
                match manifest.network_controls.ipv6_mode {
                    NetworkIpv6Mode::Block => "block",
                    NetworkIpv6Mode::Unsupported => "unsupported",
                }
                .to_owned(),
            ),
            (
                "headless_chrome_ua_patch".to_owned(),
                manifest.headless_chrome_ua_patch.to_string(),
            ),
        ]);
        Self {
            label: format!("fingerprint-chromium {}", manifest.kernel_version),
            platform: manifest.platform.clone(),
            flags,
            protocols: BTreeMap::new(),
            controls,
        }
    }

    /// 从协议引擎能力清单构造；只读取准入需要的字段，其余（许可、来源、注意事项）
    /// 不属于能力差异。
    ///
    /// # Errors
    ///
    /// JSON 不是合法的引擎清单。
    pub fn from_engine_json(text: &str) -> Result<Self, CoreError> {
        let manifest: EngineManifest = serde_json::from_str(text).map_err(|error| {
            CoreError::validation(
                ErrorCode::ValidationFailed,
                format!("proxy engine capability manifest is invalid: {error}"),
            )
        })?;
        let protocols = manifest
            .protocols
            .into_iter()
            .map(|(name, spec)| {
                (
                    name,
                    ProtocolCapability {
                        tier: spec.tier,
                        transports: spec.transports.into_iter().collect(),
                        tls_modes: spec.tls_modes.into_iter().collect(),
                    },
                )
            })
            .collect();
        Ok(Self {
            label: format!("{} {}", manifest.engine, manifest.version),
            platform: manifest.platform,
            flags: BTreeMap::new(),
            protocols,
            controls: BTreeMap::new(),
        })
    }
}

/// 引擎清单里的能力子集；字段缺失是解析错误，未列出的字段被忽略。
#[derive(Debug, Deserialize)]
struct EngineManifest {
    engine: String,
    version: String,
    platform: String,
    protocols: BTreeMap<String, EngineProtocol>,
}

#[derive(Debug, Deserialize)]
struct EngineProtocol {
    tier: String,
    transports: Vec<String>,
    tls_modes: Vec<String>,
}

/// 一次升级的全部差异；按平台、flag、协议与控制分组，顺序稳定。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct CapabilityDiff {
    pub platform: Option<PlatformChange>,
    pub flags: Vec<FlagChange>,
    pub protocols: Vec<ProtocolChange>,
    pub controls: Vec<ControlChange>,
}

impl CapabilityDiff {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.platform.is_none()
            && self.flags.is_empty()
            && self.protocols.is_empty()
            && self.controls.is_empty()
    }

    /// 退化项：每一条都意味着当前已声明的能力在候选版本里消失或收窄。
    fn regressions(&self) -> Vec<String> {
        let mut blockers = Vec::new();
        if let Some(change) = &self.platform {
            blockers.push(format!(
                "platform changes from `{}` to `{}`",
                change.from, change.to
            ));
        }
        for change in &self.flags {
            match change {
                FlagChange::Removed { flag } => {
                    blockers.push(format!("flag `{flag}` is no longer declared"));
                }
                FlagChange::TypeChanged { flag, from, to } => blockers.push(format!(
                    "flag `{flag}` changes type from {} to {}",
                    from.as_deref().unwrap_or("untyped"),
                    to.as_deref().unwrap_or("untyped")
                )),
                FlagChange::ValuesRemoved {
                    flag,
                    scope,
                    values,
                } => blockers.push(format!(
                    "flag `{flag}` ({scope}) loses allowed values: {}",
                    values.join(", ")
                )),
                FlagChange::ValuesRestricted { flag, scope } => blockers.push(format!(
                    "flag `{flag}` ({scope}) becomes restricted to an explicit list"
                )),
                FlagChange::Added { .. }
                | FlagChange::ValuesAdded { .. }
                | FlagChange::ValuesUnrestricted { .. } => {}
            }
        }
        for change in &self.protocols {
            match change {
                ProtocolChange::Removed { protocol } => {
                    blockers.push(format!("protocol `{protocol}` is no longer declared"));
                }
                ProtocolChange::TierChanged { protocol, from, to } => {
                    if tier_level(to) < tier_level(from) {
                        blockers.push(format!(
                            "protocol `{protocol}` drops from tier {from} to {to}"
                        ));
                    }
                }
                ProtocolChange::TransportsRemoved {
                    protocol,
                    transports,
                } => blockers.push(format!(
                    "protocol `{protocol}` loses transports: {}",
                    transports.join(", ")
                )),
                ProtocolChange::TlsModesRemoved { protocol, modes } => blockers.push(format!(
                    "protocol `{protocol}` loses TLS modes: {}",
                    modes.join(", ")
                )),
                ProtocolChange::Added { .. }
                | ProtocolChange::TransportsAdded { .. }
                | ProtocolChange::TlsModesAdded { .. } => {}
            }
        }
        for change in &self.controls {
            if change.downgraded {
                blockers.push(format!(
                    "control `{}` drops from {} to {}",
                    change.name, change.from, change.to
                ));
            }
        }
        blockers
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PlatformChange {
    pub from: String,
    pub to: String,
}

/// 单个 flag 的变化；`scope` 为平台名或 `all platforms`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum FlagChange {
    Added {
        flag: String,
    },
    Removed {
        flag: String,
    },
    TypeChanged {
        flag: String,
        from: Option<String>,
        to: Option<String>,
    },
    ValuesAdded {
        flag: String,
        scope: String,
        values: Vec<String>,
    },
    ValuesRemoved {
        flag: String,
        scope: String,
        values: Vec<String>,
    },
    /// 从显式列表回到"形式合法即可"：放宽，不阻塞准入。
    ValuesUnrestricted {
        flag: String,
        scope: String,
        values: Vec<String>,
    },
    /// 从"形式合法即可"变成显式列表：收紧，按退化处理。
    ValuesRestricted {
        flag: String,
        scope: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum ProtocolChange {
    Added {
        protocol: String,
    },
    Removed {
        protocol: String,
    },
    TierChanged {
        protocol: String,
        from: String,
        to: String,
    },
    TransportsAdded {
        protocol: String,
        transports: Vec<String>,
    },
    TransportsRemoved {
        protocol: String,
        transports: Vec<String>,
    },
    TlsModesAdded {
        protocol: String,
        modes: Vec<String>,
    },
    TlsModesRemoved {
        protocol: String,
        modes: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ControlChange {
    pub name: String,
    pub from: String,
    pub to: String,
    /// 候选值低于当前值；只有这种情况会阻塞准入。
    pub downgraded: bool,
}

/// 准入结论。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub enum AdmissionVerdict {
    Admit,
    /// 至少一项能力退化；`blockers` 逐一给出人可读原因。
    Refuse {
        blockers: Vec<String>,
    },
}

/// 差异与结论一起返回，因为界面必须同时展示"能准入"和"准入会改变什么"。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Qualification {
    pub verdict: AdmissionVerdict,
    pub diff: CapabilityDiff,
}

/// 比较当前与候选能力，给出差异和准入结论。
///
/// 规则：相同或只增加能力时 `Admit`；任何平台、flag、取值、控制或协议能力退化时
/// `Refuse`。参数顺序固定为"当前 → 候选"，方向反了判定也会反。
#[must_use]
pub fn qualify(current: &CapabilityProfile, candidate: &CapabilityProfile) -> Qualification {
    let diff = diff(current, candidate);
    let blockers = diff.regressions();
    let verdict = if blockers.is_empty() {
        AdmissionVerdict::Admit
    } else {
        AdmissionVerdict::Refuse { blockers }
    };
    Qualification { verdict, diff }
}

/// 计算差异，不做判定；控制面可以只用它渲染表格。
#[must_use]
pub fn diff(current: &CapabilityProfile, candidate: &CapabilityProfile) -> CapabilityDiff {
    let mut diff = CapabilityDiff::default();
    if current.platform != candidate.platform {
        diff.platform = Some(PlatformChange {
            from: current.platform.clone(),
            to: candidate.platform.clone(),
        });
    }
    let flags: BTreeSet<&String> = current.flags.keys().chain(candidate.flags.keys()).collect();
    for flag in flags {
        match (current.flags.get(flag), candidate.flags.get(flag)) {
            (Some(old), Some(new)) => {
                if old.value_type != new.value_type {
                    diff.flags.push(FlagChange::TypeChanged {
                        flag: flag.clone(),
                        from: old.value_type.clone(),
                        to: new.value_type.clone(),
                    });
                }
                diff.flags.extend(flag_value_changes(flag, old, new));
            }
            (Some(_), None) => diff.flags.push(FlagChange::Removed { flag: flag.clone() }),
            (None, Some(_)) => diff.flags.push(FlagChange::Added { flag: flag.clone() }),
            (None, None) => unreachable!("名字来自两侧键的并集"),
        }
    }
    let protocols: BTreeSet<&String> = current
        .protocols
        .keys()
        .chain(candidate.protocols.keys())
        .collect();
    for protocol in protocols {
        match (
            current.protocols.get(protocol),
            candidate.protocols.get(protocol),
        ) {
            (Some(old), Some(new)) => {
                if old.tier != new.tier {
                    diff.protocols.push(ProtocolChange::TierChanged {
                        protocol: protocol.clone(),
                        from: old.tier.clone(),
                        to: new.tier.clone(),
                    });
                }
                let transports_removed = old
                    .transports
                    .difference(&new.transports)
                    .cloned()
                    .collect::<Vec<_>>();
                let transports_added = new
                    .transports
                    .difference(&old.transports)
                    .cloned()
                    .collect::<Vec<_>>();
                if !transports_removed.is_empty() {
                    diff.protocols.push(ProtocolChange::TransportsRemoved {
                        protocol: protocol.clone(),
                        transports: transports_removed,
                    });
                }
                if !transports_added.is_empty() {
                    diff.protocols.push(ProtocolChange::TransportsAdded {
                        protocol: protocol.clone(),
                        transports: transports_added,
                    });
                }
                let modes_removed = old
                    .tls_modes
                    .difference(&new.tls_modes)
                    .cloned()
                    .collect::<Vec<_>>();
                let modes_added = new
                    .tls_modes
                    .difference(&old.tls_modes)
                    .cloned()
                    .collect::<Vec<_>>();
                if !modes_removed.is_empty() {
                    diff.protocols.push(ProtocolChange::TlsModesRemoved {
                        protocol: protocol.clone(),
                        modes: modes_removed,
                    });
                }
                if !modes_added.is_empty() {
                    diff.protocols.push(ProtocolChange::TlsModesAdded {
                        protocol: protocol.clone(),
                        modes: modes_added,
                    });
                }
            }
            (Some(_), None) => diff.protocols.push(ProtocolChange::Removed {
                protocol: protocol.clone(),
            }),
            (None, Some(_)) => diff.protocols.push(ProtocolChange::Added {
                protocol: protocol.clone(),
            }),
            (None, None) => unreachable!("名字来自两侧键的并集"),
        }
    }
    let controls: BTreeSet<&String> = current
        .controls
        .keys()
        .chain(candidate.controls.keys())
        .collect();
    for name in controls {
        match (current.controls.get(name), candidate.controls.get(name)) {
            (Some(from), Some(to)) if from != to => diff.controls.push(ControlChange {
                name: name.clone(),
                from: from.clone(),
                to: to.clone(),
                downgraded: control_level(name, to) < control_level(name, from),
            }),
            _ => {}
        }
    }
    diff
}

/// 单个 flag 的取值变化；三个平台一致时合并成一行。
fn flag_value_changes(flag: &str, old: &FlagCapability, new: &FlagCapability) -> Vec<FlagChange> {
    let mut per_platform: BTreeMap<&str, ValuesDelta> = BTreeMap::new();
    for platform in PERSONA_PLATFORMS {
        let old_values = old.per_platform.get(platform).and_then(Option::as_ref);
        let new_values = new.per_platform.get(platform).and_then(Option::as_ref);
        let delta = match (old_values, new_values) {
            (Some(old_values), Some(new_values)) => {
                let removed: Vec<String> = old_values.difference(new_values).cloned().collect();
                let added: Vec<String> = new_values.difference(old_values).cloned().collect();
                match (removed.is_empty(), added.is_empty()) {
                    (true, true) => continue,
                    (false, true) => ValuesDelta::Removed(removed),
                    (true, false) => ValuesDelta::Added(added),
                    (false, false) => {
                        // 同时增删两行，表格里分别可读。
                        per_platform.insert(platform, ValuesDelta::Removed(removed));
                        ValuesDelta::Added(added)
                    }
                }
            }
            (Some(old_values), None) => {
                ValuesDelta::Unrestricted(old_values.iter().cloned().collect())
            }
            (None, Some(new_values)) => {
                ValuesDelta::Restricted(new_values.iter().cloned().collect())
            }
            (None, None) => continue,
        };
        per_platform.insert(platform, delta);
    }
    if per_platform.len() == PERSONA_PLATFORMS.len()
        && per_platform
            .values()
            .all(|delta| *delta == per_platform[PERSONA_PLATFORMS[0]])
    {
        let delta = per_platform
            .remove(PERSONA_PLATFORMS[0])
            .expect("three identical entries");
        return vec![delta.into_change(flag, ALL_PLATFORMS)];
    }
    per_platform
        .into_iter()
        .map(|(platform, delta)| delta.into_change(flag, platform))
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ValuesDelta {
    Added(Vec<String>),
    Removed(Vec<String>),
    Unrestricted(Vec<String>),
    Restricted(Vec<String>),
}

impl ValuesDelta {
    fn into_change(self, flag: &str, scope: &str) -> FlagChange {
        match self {
            Self::Added(values) => FlagChange::ValuesAdded {
                flag: flag.to_owned(),
                scope: scope.to_owned(),
                values,
            },
            Self::Removed(values) => FlagChange::ValuesRemoved {
                flag: flag.to_owned(),
                scope: scope.to_owned(),
                values,
            },
            Self::Unrestricted(values) => FlagChange::ValuesUnrestricted {
                flag: flag.to_owned(),
                scope: scope.to_owned(),
                values,
            },
            Self::Restricted(_) => FlagChange::ValuesRestricted {
                flag: flag.to_owned(),
                scope: scope.to_owned(),
            },
        }
    }
}

/// 控制取值的能力等级；未知取值按 0 处理——没被证明的能力不参与放宽。
fn control_level(name: &str, value: &str) -> u8 {
    match (name, value) {
        ("network.doh_mode", "disabled")
        | ("network.ipv6_mode", "block")
        | ("headless_chrome_ua_patch", "true") => 1,
        _ => 0,
    }
}

/// 协议等级的严格程度；`A` 参与发布门禁，`B` 只声明支持，`basic` 是基础转发。
fn tier_level(tier: &str) -> u8 {
    match tier {
        "A" => 2,
        "B" => 1,
        _ => 0,
    }
}

/// 把清单里的 JSON 标量规范化成稳定文本，供集合比较与展示。
fn canonical(value: &serde_json::Value) -> String {
    // 字符串不带 JSON 引号：差异表格直接展示 `1920,1080`，而不是 `"1920,1080"`。
    match value {
        serde_json::Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENGINE_MANIFEST: &str =
        include_str!("../../../../docs/contracts/manifests/xray-core-v26.11.9-macos-arm64.json");

    fn pinned() -> CapabilityManifest {
        CapabilityManifest::pinned().expect("pinned manifest")
    }

    /// 以真实清单为基线改一个字段，得到候选清单。
    fn candidate(edit: impl FnOnce(&mut serde_json::Value)) -> CapabilityManifest {
        let mut value = serde_json::to_value(pinned()).expect("serialize pinned manifest");
        edit(&mut value);
        serde_json::from_value(value).expect("candidate manifest")
    }

    fn blockers(qualification: &Qualification) -> &[String] {
        match &qualification.verdict {
            AdmissionVerdict::Admit => &[],
            AdmissionVerdict::Refuse { blockers } => blockers,
        }
    }

    // PRD-FR-052
    #[test]
    fn the_same_version_is_admitted_with_no_diff() {
        let current = CapabilityProfile::from_kernel(&pinned());
        let qualification = qualify(&current, &current);
        assert_eq!(qualification.verdict, AdmissionVerdict::Admit);
        assert!(qualification.diff.is_empty(), "{:?}", qualification.diff);
        assert_eq!(current.label, "fingerprint-chromium 148.0.7778.215");
    }

    // PRD-FR-051
    #[test]
    fn added_capabilities_are_listed_and_admitted() {
        let current = CapabilityProfile::from_kernel(&pinned());
        let upgraded = candidate(|manifest| {
            manifest["flags"]
                .as_object_mut()
                .expect("flags")
                .insert("mute-audio".into(), serde_json::json!({"type": "boolean"}));
            manifest["flags"]["window-size"]["values"]
                .as_array_mut()
                .expect("values")
                .push(serde_json::json!("3840,2160"));
        });
        let qualification = qualify(&current, &CapabilityProfile::from_kernel(&upgraded));
        assert_eq!(qualification.verdict, AdmissionVerdict::Admit);
        assert!(qualification.diff.flags.contains(&FlagChange::Added {
            flag: "mute-audio".into()
        }));
        assert!(qualification.diff.flags.contains(&FlagChange::ValuesAdded {
            flag: "window-size".into(),
            scope: ALL_PLATFORMS.into(),
            values: vec!["3840,2160".into()],
        }));
    }

    #[test]
    fn a_removed_flag_value_is_refused() {
        let current = CapabilityProfile::from_kernel(&pinned());
        let narrowed = candidate(|manifest| {
            manifest["flags"]["window-size"]["values"]
                .as_array_mut()
                .expect("values")
                .retain(|value| value.as_str() != Some("1920,1080"));
        });
        let qualification = qualify(&current, &CapabilityProfile::from_kernel(&narrowed));
        assert!(matches!(
            qualification.verdict,
            AdmissionVerdict::Refuse { .. }
        ));
        let blockers = blockers(&qualification);
        assert!(
            blockers
                .iter()
                .any(|line| line.contains("window-size") && line.contains("1920,1080")),
            "{blockers:?}"
        );
    }

    // PRD-FR-053
    #[test]
    fn a_removed_flag_or_stricter_value_set_is_refused() {
        let current = CapabilityProfile::from_kernel(&pinned());
        let removed = candidate(|manifest| {
            manifest["flags"]
                .as_object_mut()
                .expect("flags")
                .remove("disable-spoofing");
        });
        let qualification = qualify(&current, &CapabilityProfile::from_kernel(&removed));
        assert!(
            blockers(&qualification)
                .iter()
                .any(|line| line.contains("`disable-spoofing` is no longer declared")),
            "{:?}",
            blockers(&qualification)
        );

        // `lang` 缺省 `values` 表示"形式合法即可"；补一个列表就是收紧。
        let restricted = candidate(|manifest| {
            manifest["flags"]["lang"] = serde_json::json!({"type": "string", "values": ["en-US"]});
        });
        let qualification = qualify(&current, &CapabilityProfile::from_kernel(&restricted));
        assert!(
            blockers(&qualification)
                .iter()
                .any(|line| line.contains("`lang` (all platforms) becomes restricted")),
            "{:?}",
            blockers(&qualification)
        );
    }

    #[test]
    fn per_platform_values_supersede_the_shared_list() {
        let narrowed = candidate(|manifest| {
            manifest["flags"]["fingerprint-brand-version"] = serde_json::json!({
                "type": "string",
                "values": ["148.0.0.0", "149.0.0.0"],
                "per_platform_values": {
                    "windows": ["149.0.0.0"],
                    "macos": ["149.0.0.0"],
                    "linux": ["149.0.0.0"]
                }
            });
        });
        let profile = CapabilityProfile::from_kernel(&narrowed);
        let macos = profile.flags["fingerprint-brand-version"].per_platform["macos"]
            .as_ref()
            .expect("declared");
        assert!(
            !macos.contains("148.0.0.0"),
            "per_platform_values must win over values"
        );
        // 三个平台都收窄，差异合并为一行。
        let current = CapabilityProfile::from_kernel(&pinned());
        let qualification = qualify(&current, &profile);
        assert_eq!(
            qualification.diff.flags,
            vec![FlagChange::ValuesRestricted {
                flag: "fingerprint-brand-version".into(),
                scope: ALL_PLATFORMS.into(),
            }]
        );
    }

    #[test]
    fn a_network_control_downgrade_is_refused() {
        let current = CapabilityProfile::from_kernel(&pinned());
        let degraded = candidate(|manifest| {
            manifest["network_controls"]["doh_mode"] = serde_json::json!("unsupported");
        });
        let qualification = qualify(&current, &CapabilityProfile::from_kernel(&degraded));
        let blockers = blockers(&qualification);
        assert!(
            blockers
                .iter()
                .any(|line| line.contains("network.doh_mode") && line.contains("unsupported")),
            "{blockers:?}"
        );
        assert_eq!(qualification.diff.controls.len(), 1);
    }

    #[test]
    fn a_platform_swap_is_refused() {
        let current = CapabilityProfile::from_kernel(&pinned());
        // 换到一个与宿主清单不同的平台：宿主本身就是 Linux 时不能再换 Linux。
        let other = if current.platform == "linux-x86_64" {
            "windows-x64"
        } else {
            "linux-x86_64"
        };
        let swapped = candidate(|manifest| manifest["platform"] = serde_json::json!(other));
        let qualification = qualify(&current, &CapabilityProfile::from_kernel(&swapped));
        assert!(matches!(
            qualification.verdict,
            AdmissionVerdict::Refuse { .. }
        ));
        assert_eq!(
            qualification.diff.platform,
            Some(PlatformChange {
                from: current.platform.clone(),
                to: other.into(),
            })
        );
    }

    #[test]
    fn protocol_capabilities_are_diffed_and_gated() {
        let current = CapabilityProfile::from_engine_json(ENGINE_MANIFEST).expect("engine");
        assert_eq!(current.label, "xray-core v26.11.9");
        let mut value: serde_json::Value = serde_json::from_str(ENGINE_MANIFEST).expect("json");

        // 新增协议：准入，并列在差异里。
        value["protocols"]["socks5"] = serde_json::json!({
            "tier": "basic",
            "transports": ["tcp"],
            "tls_modes": ["none"]
        });
        let added = CapabilityProfile::from_engine_json(&value.to_string()).expect("candidate");
        let qualification = qualify(&current, &added);
        assert_eq!(qualification.verdict, AdmissionVerdict::Admit);
        assert_eq!(
            qualification.diff.protocols,
            vec![ProtocolChange::Added {
                protocol: "socks5".into()
            }]
        );

        // 移除协议与降级传输：拒绝。
        value["protocols"]
            .as_object_mut()
            .expect("protocols")
            .remove("hysteria2");
        value["protocols"]["vless"]["transports"] = serde_json::json!(["tcp"]);
        let degraded = CapabilityProfile::from_engine_json(&value.to_string()).expect("candidate");
        let qualification = qualify(&current, &degraded);
        let blockers = blockers(&qualification);
        assert!(
            blockers
                .iter()
                .any(|line| line == "protocol `hysteria2` is no longer declared"),
            "{blockers:?}"
        );
        assert!(
            blockers
                .iter()
                .any(|line| line.contains("`vless` loses transports") && line.contains("ws")),
            "{blockers:?}"
        );
    }

    #[test]
    fn a_tier_downgrade_is_refused_and_an_upgrade_is_admitted() {
        let current = CapabilityProfile::from_engine_json(ENGINE_MANIFEST).expect("engine");
        let mut value: serde_json::Value = serde_json::from_str(ENGINE_MANIFEST).expect("json");
        value["protocols"]["vless"]["tier"] = serde_json::json!("B");
        let downgraded =
            CapabilityProfile::from_engine_json(&value.to_string()).expect("candidate");
        let qualification = qualify(&current, &downgraded);
        assert!(
            blockers(&qualification)
                .iter()
                .any(|line| line == "protocol `vless` drops from tier A to B"),
            "{:?}",
            blockers(&qualification)
        );

        // 反向：Tier B 升到 A 是加强，不阻塞。
        let upgraded = qualify(&downgraded, &current);
        assert_eq!(upgraded.verdict, AdmissionVerdict::Admit);
        assert_eq!(
            upgraded.diff.protocols,
            vec![ProtocolChange::TierChanged {
                protocol: "vless".into(),
                from: "B".into(),
                to: "A".into(),
            }]
        );
    }

    #[test]
    fn an_invalid_engine_manifest_is_a_validation_error() {
        let error = CapabilityProfile::from_engine_json("{\"engine\":\"xray-core\"}")
            .expect_err("missing fields must fail");
        assert_eq!(error.code(), ErrorCode::ValidationFailed);
    }
}

/// 钉住的协议引擎清单元数据：UI 用它展示许可与来源（`UI-012`）。
///
/// 与准入解析分开：准入只关心能力差异，而界面需要的是"这一版从哪来、什么许可"。
/// 两者读同一份文件，避免出现两份事实。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct EngineProvenance {
    pub engine: String,
    pub version: String,
    pub license: String,
    pub source_url: String,
}

const PINNED_ENGINE_MANIFEST_LINUX: &str =
    include_str!("../../../../docs/contracts/manifests/xray-core-v26.11.9-linux-x86_64.json");
const PINNED_ENGINE_MANIFEST_MACOS: &str =
    include_str!("../../../../docs/contracts/manifests/xray-core-v26.11.9-macos-arm64.json");

/// 当前平台钉住的引擎清单原文。
fn pinned_engine_manifest() -> &'static str {
    if cfg!(target_os = "macos") {
        PINNED_ENGINE_MANIFEST_MACOS
    } else {
        PINNED_ENGINE_MANIFEST_LINUX
    }
}

/// 钉住引擎的许可与来源；解析失败返回 `None`，界面据此隐藏该区块而不是编造。
#[must_use]
pub fn engine_provenance() -> Option<EngineProvenance> {
    #[derive(serde::Deserialize)]
    struct Manifest {
        engine: String,
        version: String,
        license: String,
        source_url: String,
    }
    serde_json::from_str::<Manifest>(pinned_engine_manifest())
        .ok()
        .map(|manifest| EngineProvenance {
            engine: manifest.engine,
            version: manifest.version,
            license: manifest.license,
            source_url: manifest.source_url,
        })
}
