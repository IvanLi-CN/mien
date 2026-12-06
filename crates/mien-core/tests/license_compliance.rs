//! 协议引擎再分发的**可验证部分**（`ENGINE-007` / `SEC-007`）。
//!
//! 这两个门禁的完整判据包含人工法律评审（谁评审、何时、结论），测试无法代替。
//! 但其中四项是机器可查的，且改一行就会悄悄破坏：
//! 1. 钉住清单声明 `MPL-2.0`；
//! 2. 清单带可追溯的来源 URL，且指向钉住的版本；
//! 3. `NOTICE` 登记了同一组许可与来源；
//! 4. 许可证正文 `LICENSES/MPL-2.0.txt` 真实存在。
//!
//! 任何一项缺失，再分发就失去合规基础，因此让它们在这里失败。

use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|path| path.parent())
        .expect("repository root")
        .to_path_buf()
}

fn read(relative: &str) -> String {
    std::fs::read_to_string(repo_root().join(relative))
        .unwrap_or_else(|error| panic!("read {relative}: {error}"))
}

// PRD-FR-062
/// 钉住清单必须是 MPL-2.0，且来源 URL 指向那个版本。
#[test]
fn the_pinned_engine_manifest_declares_mpl_and_a_versioned_source() {
    let provenance = mien_core::kernel::admission::engine_provenance()
        .expect("the pinned engine manifest must parse");

    assert_eq!(
        provenance.license, "MPL-2.0",
        "Xray-core is MPL-2.0; a different value means the licence claim drifted"
    );
    assert!(
        provenance.source_url.contains(&provenance.version),
        "source_url {:?} must name the pinned version {:?}",
        provenance.source_url,
        provenance.version
    );
    assert_eq!(provenance.engine, "xray-core");
}

/// `NOTICE` 必须为同一组件登记相同许可与来源，否则分发物与清单互相矛盾。
#[test]
fn the_notice_entry_matches_the_pinned_manifest() {
    let notice = read("NOTICE");
    let provenance = mien_core::kernel::admission::engine_provenance()
        .expect("the pinned engine manifest must parse");

    let entry = notice
        .split("Component: ")
        .find(|block| block.starts_with(&provenance.engine))
        .unwrap_or_else(|| panic!("NOTICE has no entry for {}", provenance.engine));

    assert!(
        entry.contains(&format!("Version: {}", provenance.version)),
        "NOTICE entry must state the pinned version"
    );
    assert!(
        entry.contains(&format!("License: {}", provenance.license)),
        "NOTICE entry must state the licence the manifest declares"
    );
    assert!(
        entry.contains(&format!("Source: {}", provenance.source_url)),
        "NOTICE entry must carry the same source URL as the manifest"
    );
}

/// `LICENSES/MPL-2.0.txt` 必须带完整正文，而不只是一个标识。
///
/// 这些文件曾经是五行生成存根，各自写着「缺原文即阻断发布」。补齐之后断言
/// 收紧：既要标识，也要正文里真实存在的条款 —— 只查标识的话，把文件退回存根
/// 也能过。
#[test]
fn the_mpl_slot_carries_the_full_licence_text() {
    let text = read("LICENSES/MPL-2.0.txt");
    assert!(
        text.starts_with("SPDX-License-Identifier: MPL-2.0"),
        "LICENSES/MPL-2.0.txt must declare the MPL-2.0 identifier on its first line"
    );
    assert!(
        text.contains("Mozilla Public License Version 2.0"),
        "the file must carry the licence title, not only an SPDX stub"
    );
    // 两个必备条款：定义表与「源代码形式」定义，缺任一条都说明正文不完整。
    assert!(
        text.contains("1. Definitions"),
        "the licence body is missing its definitions section"
    );
    assert!(
        text.contains("Source Code Form"),
        "the licence body is missing the Source Code Form definition"
    );
    assert!(
        text.len() > 10_000,
        "the MPL-2.0 text is far shorter than the real licence ({} bytes)",
        text.len()
    );
}
