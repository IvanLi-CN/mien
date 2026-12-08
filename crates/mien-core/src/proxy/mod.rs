//! Proxy gateway: Xray bootstrap, dynamic resources, and shared outbound lifecycle.

pub mod api;
pub mod attach;
pub mod engine;
pub mod gateway;
pub mod installs;
pub mod keys;
pub mod share_link;
pub mod xray;

/// 代理单元测试共用的引擎管理 API 替身。
#[cfg(test)]
pub(crate) mod test_support {
    use std::sync::Mutex;

    use super::api;

    /// 内存里的 Xray 管理 API：每次调用都留下资源，测试据此断言控制器
    /// 创建或删除了什么。`AddRule` 的 `should_append` 也按真实引擎语义记录。
    #[derive(Default)]
    pub(crate) struct Fake {
        pub(crate) ins: Mutex<Vec<api::Inbound>>,
        pub(crate) outs: Mutex<Vec<api::Outbound>>,
        pub(crate) rules: Mutex<Vec<api::Rule>>,
        /// `AddRule::should_append` of every call; a `false` replaces the list like Xray does.
        pub(crate) rule_appends: Mutex<Vec<bool>>,
    }

    impl api::XrayApi for Fake {
        fn list_inbounds(&self) -> Result<Vec<api::Inbound>, api::ApiError> {
            Ok(self.ins.lock().unwrap().clone())
        }
        fn list_outbounds(&self) -> Result<Vec<api::Outbound>, api::ApiError> {
            Ok(self.outs.lock().unwrap().clone())
        }
        fn list_rules(&self) -> Result<Vec<api::Rule>, api::ApiError> {
            Ok(self.rules.lock().unwrap().clone())
        }
        fn add_inbound(&self, x: api::Inbound) -> Result<(), api::ApiError> {
            self.ins.lock().unwrap().push(x);
            Ok(())
        }
        fn remove_inbound(&self, t: &str) -> Result<(), api::ApiError> {
            self.ins.lock().unwrap().retain(|x| x.tag != t);
            Ok(())
        }
        fn add_outbound(&self, x: api::Outbound) -> Result<(), api::ApiError> {
            self.outs.lock().unwrap().push(x);
            Ok(())
        }
        fn remove_outbound(&self, t: &str) -> Result<(), api::ApiError> {
            self.outs.lock().unwrap().retain(|x| x.tag != t);
            Ok(())
        }
        fn add_rule(&self, x: api::Rule, append: bool) -> Result<(), api::ApiError> {
            self.rule_appends.lock().unwrap().push(append);
            let mut rules = self.rules.lock().unwrap();
            if !append {
                rules.clear();
            }
            rules.push(x);
            Ok(())
        }
        fn remove_rule(&self, t: &str) -> Result<(), api::ApiError> {
            self.rules.lock().unwrap().retain(|x| x.tag != t);
            Ok(())
        }
    }
}
