//! KERNEL-010：内核 148 的已知越界访问报告必须有结论。
//!
//! 上游 #102（WebGL readPixels 打包 16 位格式按 RGBA8888 处理，渲染进程可触发堆越界读写）
//! 无法在本仓库修复。`docs/adr/0002-pin-kernel-148.md` 的结论是：强制平台沙箱、容器禁止
//! 默认 `--no-sandbox`、保留补丁分支预案，并跟踪上游。
//!
//! 结论落在清单数据里，而数据没有测试守着时会被静默改掉。这条测试守两件事：三个 148 平台
//! 都登记了 #102（以及 #98/#99），以及没有任何一个平台把沙箱降级为 `none`。

use std::path::{Path, PathBuf};

use mien_core::fingerprint::capability::CapabilityManifest;

const VERSION: &str = "148.0.7778.215";

/// PRD 已知问题表要求 148 的三个平台都登记的上游问题。
const CROSS_PLATFORM: [&str; 3] = ["#98", "#99", "#102"];

/// 越界访问本身，单独点名以便失败信息说清是哪一条不见了。
const OUT_OF_BOUNDS: &str = "#102";

const PLATFORMS: [&str; 3] = ["linux-x86_64", "macos-arm64", "windows-x64"];

fn manifest_path(platform: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/contracts/manifests")
        .join(format!("fingerprint-chromium-{VERSION}-{platform}.json"))
}

fn manifest(platform: &str) -> CapabilityManifest {
    CapabilityManifest::from_path(&manifest_path(platform))
        .unwrap_or_else(|error| panic!("{platform} manifest must parse: {error}"))
}

#[test]
fn the_148_manifests_register_the_documented_known_issues() {
    for platform in PLATFORMS {
        let manifest = manifest(platform);
        for issue in CROSS_PLATFORM {
            assert!(
                manifest.known_issues.iter().any(|entry| entry == issue),
                "{platform} must register {issue}; got {:?}",
                manifest.known_issues
            );
        }
    }
}

/// #108（CreepJS 在部分 Windows 环境卡住）是平台特定的。
///
/// 把它抄到 macOS 或 Linux 清单上，会让泄漏进清单的清单之外的事实失去可信度；反过来从
/// windows-x64 删掉，则是漏记。两个方向都要红。
#[test]
fn only_the_windows_manifest_registers_the_windows_only_issue() {
    for platform in PLATFORMS {
        let manifest = manifest(platform);
        let registered = manifest.known_issues.iter().any(|entry| entry == "#108");
        assert_eq!(
            registered,
            platform == "windows-x64",
            "{platform} #108 registration must match its platform scope; got {:?}",
            manifest.known_issues
        );
    }
}

/// 缓解措施必须还在：越界访问的兜底是沙箱，不是别的。
#[test]
fn every_148_manifest_keeps_a_platform_sandbox_as_the_mitigation() {
    for platform in PLATFORMS {
        let manifest = manifest(platform);
        assert!(
            manifest
                .known_issues
                .iter()
                .any(|entry| entry == OUT_OF_BOUNDS),
            "{platform} must still declare {OUT_OF_BOUNDS}, which is the reason this test exists"
        );
        assert_ne!(
            manifest.sandbox_kind, "none",
            "{platform} runs {OUT_OF_BOUNDS} unsandboxed; the mitigation is gone"
        );
    }
}
