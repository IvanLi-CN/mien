//! Xray bootstrap configuration and stable resource tags.
use super::{api::XrayApi, engine::EngineController};
use crate::error::{CoreError, ErrorCode};
use serde_json::{Value, json};

/// Build the minimum engine config. Port 0 is a request to allocate a loopback
/// port; process startup replaces it because Xray v26.11.9 does not bind port 0.
pub fn bootstrap_config(api_port: u16) -> Result<Value, CoreError> {
    // `warning` 会吞掉出站失败的原因（引擎把一次失败的握手记在 info/debug 里），
    // 诊断代理问题时可以设 `MIEN_ENGINE_LOGLEVEL=debug` 打开；默认仍保持安静，
    // 因为它同时决定日志体积。
    let level = match std::env::var("MIEN_ENGINE_LOGLEVEL") {
        Ok(value)
            if matches!(
                value.as_str(),
                "debug" | "info" | "warning" | "error" | "none"
            ) =>
        {
            value
        }
        Ok(value) => {
            // 不静默丢弃：写错的级别会让诊断失效，而失败原因恰恰是日志。
            tracing::warn!(
                value,
                "MIEN_ENGINE_LOGLEVEL is not one of debug/info/warning/error/none; using warning"
            );
            "warning".into()
        }
        Err(_) => "warning".into(),
    };
    let mut c = json!({"log":{"loglevel": level},"api":{"tag":"api","services":["HandlerService","RoutingService"]},"inbounds":[{"tag":"api","listen":"127.0.0.1","port":api_port,"protocol":"dokodemo-door","settings":{"address":"127.0.0.1","network":"tcp"}}],"outbounds":[{"tag":"block","protocol":"blackhole"}],"routing":{"domainStrategy":"AsIs","rules":[{"type":"field","inboundTag":["api"],"outboundTag":"api"}]}});
    if api_port == 0 {
        c["inbounds"][0]["port"] = json!(0)
    }
    verify_bootstrap_config(&c)?;
    Ok(c)
}
pub fn config_with_api_port(api_port: u16) -> Result<Value, CoreError> {
    if api_port == 0 {
        return Err(CoreError::validation(
            ErrorCode::ProxyConfigInvalid,
            "api_port must be non-zero",
        ));
    }
    let mut c = bootstrap_config(0)?;
    c["inbounds"][0]["port"] = json!(api_port);
    verify_bootstrap_config(&c)?;
    Ok(c)
}
pub fn verify_bootstrap_config(c: &Value) -> Result<(), CoreError> {
    let outs = c["outbounds"]
        .as_array()
        .map(|x| {
            x.iter()
                .filter_map(|o| o["tag"].as_str())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if outs.first().copied() != Some("block")
        || outs.len() != 1
        || c["inbounds"].as_array().is_none_or(|a| a.len() != 1)
        || c["inbounds"][0]["listen"] != "127.0.0.1"
        || c["inbounds"][0]["port"].as_u64().is_none()
        || c["routing"].get("final").is_some()
        || c["routing"].get("script").is_some()
        || c["routing"].get("balancers").is_some()
    {
        return Err(CoreError::validation(
            ErrorCode::ProxyEngineStartFailed,
            "bootstrap config violates the engine startup invariants",
        ));
    }
    Ok(())
}
pub fn inbound_tag(id: &str) -> String {
    format!("rt:{id}:in")
}
pub fn rule_tag(id: &str) -> String {
    format!("rt:{id}:rule")
}
pub fn proxy_server_arg(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}
pub fn verify_binary_sha256(path: &std::path::Path, expected: &str) -> Result<(), CoreError> {
    if !path.is_file() {
        return Err(CoreError::validation(
            ErrorCode::ProxyEngineNotFound,
            "proxy engine binary is missing",
        ));
    }
    let bytes = std::fs::read(path).map_err(|_| {
        CoreError::validation(
            ErrorCode::ProxyEngineNotFound,
            "proxy engine binary is unreadable",
        )
    })?;
    let actual = super::keys::sha256(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    if actual != expected {
        return Err(CoreError::validation(
            ErrorCode::ProxyEngineChecksumMismatch,
            "proxy engine binary digest does not match the install record",
        ));
    }
    Ok(())
}
pub fn assert_bootstrap<A: XrayApi>(e: &EngineController<A>, c: &Value) -> Result<(), CoreError> {
    verify_bootstrap_config(c)?;
    let tags = c["outbounds"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x["tag"].as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    e.assert_bootstrap(&tags, &c["routing"])
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bootstrap_is_loopback_block_first_and_ephemeral_request() {
        let c = bootstrap_config(0).unwrap();
        assert_eq!(c["inbounds"][0]["listen"], "127.0.0.1");
        assert_eq!(c["inbounds"][0]["port"], 0);
        assert_eq!(c["outbounds"][0]["tag"], "block");
        assert!(verify_bootstrap_config(&c).is_ok())
    }
    // PRD-FR-018
    #[test]
    fn allocated_config_is_fixed_loopback() {
        let c = config_with_api_port(12345).unwrap();
        assert_eq!(c["inbounds"][0]["port"], 12345)
    }
    #[test]
    fn bad_bootstrap_rejected() {
        let mut c = bootstrap_config(0).unwrap();
        c["outbounds"] = json!([{"tag":"direct"},{"tag":"block"}]);
        assert!(verify_bootstrap_config(&c).is_err())
    }
    #[test]
    fn tags_and_proxy_arg() {
        assert_eq!(inbound_tag("x"), "rt:x:in");
        assert_eq!(rule_tag("x"), "rt:x:rule");
        assert_eq!(proxy_server_arg(9), "http://127.0.0.1:9")
    }

    // VER-PROXY-024
    /// 运行时规则 tag 只由 runtime id 派生：同一运行时的每次计算都相同，
    /// 不同运行时之间不混用，且与入站 tag 分开。
    #[test]
    fn runtime_rule_tags_are_stable_and_distinct() {
        assert_eq!(rule_tag("rt-1"), rule_tag("rt-1"));
        assert_eq!(rule_tag("rt-1"), "rt:rt-1:rule");
        assert_ne!(rule_tag("rt-1"), rule_tag("rt-2"));
        assert_ne!(rule_tag("rt-1"), inbound_tag("rt-1"));
    }

    // VER-PROXY-024
    /// 生成的引导/管理配置不得携带 `routing.final`（或其它整表覆盖）；
    /// 即使被注入 `final`，启动断言也必须拒绝它。
    #[test]
    fn the_generated_config_never_carries_routing_final() {
        for config in [
            bootstrap_config(0).expect("bootstrap"),
            config_with_api_port(12345).expect("api port"),
        ] {
            assert!(verify_bootstrap_config(&config).is_ok());
            assert!(config["routing"].get("final").is_none(), "{config}");
            assert!(config["routing"].get("script").is_none(), "{config}");
            assert!(config["routing"].get("balancers").is_none(), "{config}");
        }

        let mut injected = bootstrap_config(0).expect("bootstrap");
        injected["routing"]["final"] = json!("block");
        assert!(
            verify_bootstrap_config(&injected).is_err(),
            "routing.final must be refused at startup"
        );
    }

    // VER-PROXY-004
    /// 缺失的引擎二进制必须报「找不到」，而不是「摘要不符」。
    ///
    /// 两者对上层的含义不同：前者是没装，后者是被换过。混成一个码会让
    /// 「有人替换了引擎」看起来像「环境没准备好」。
    #[test]
    fn a_missing_engine_binary_reports_not_found() {
        let dir = tempfile::tempdir().expect("temp dir");
        let error = verify_binary_sha256(&dir.path().join("xray"), "00").unwrap_err();
        assert_eq!(error.code(), ErrorCode::ProxyEngineNotFound);
    }

    // VER-PROXY-004
    /// 被换过的二进制必须报摘要不符：这是「这份文件就是清单钉的那个引擎」的唯一保证。
    #[test]
    fn a_swapped_engine_binary_reports_a_checksum_mismatch() {
        let dir = tempfile::tempdir().expect("temp dir");
        let binary = dir.path().join("xray");
        std::fs::write(&binary, b"not the pinned engine").expect("write");
        let error = verify_binary_sha256(&binary, &"00".repeat(32)).unwrap_err();
        assert_eq!(error.code(), ErrorCode::ProxyEngineChecksumMismatch);
    }

    // VER-PROXY-004
    #[test]
    fn a_matching_digest_is_accepted() {
        let dir = tempfile::tempdir().expect("temp dir");
        let binary = dir.path().join("xray");
        std::fs::write(&binary, b"engine bytes").expect("write");
        let digest = super::super::keys::sha256(b"engine bytes")
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>();
        verify_binary_sha256(&binary, &digest).expect("a matching digest is accepted");
    }
}
