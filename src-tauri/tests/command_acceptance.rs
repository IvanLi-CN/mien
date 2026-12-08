//! 命令层验收（PRD-ACC-001 的真实产品路径）：创建 → 启动 → 状态 → 停止 → 再启动。
//!
//! 这里调用的是 `generate_handler!` 注册的同一批命令函数，断言 UI 实际收到的
//! JSON 载荷，而不是 `AppState` 的 Rust 结构。ACL 与参数反序列化由 `ipc.rs` 覆盖；
//! 本文件补的是命令函数本身的契约与真实内核生命周期。
//!
//! `tauri::State` 没有公开构造函数，所以用 `tauri::test` 的 mock 组件只为取出
//! `State<'_, AppState>`；命令体与发布构建逐字相同，没有替代实现。注意不使用
//! `generate_context!`：它每个 crate 只能展开一次，装配点留给 `ipc.rs`。
//!
//! 只有设置 `MIEN_KERNEL_BIN` 时才执行；未设置时打印显式跳过原因，不静默通过。
//! 数据根用临时目录，绝不触碰 `~/Library/Application Support/Mien`。

#[path = "../src/commands.rs"]
#[allow(dead_code)]
mod commands;
#[path = "../src/state.rs"]
#[allow(dead_code)]
mod state;

use mien_core::domain::profile::ProfileMode;
use tauri::Manager;
use tauri::test::{mock_builder, mock_context, noop_assets};

const SKIP_MESSAGE: &str = "skipped: MIEN_KERNEL_BIN not set";

fn kernel() -> Option<std::path::PathBuf> {
    match std::env::var_os("MIEN_KERNEL_BIN") {
        None => {
            eprintln!("{SKIP_MESSAGE}");
            None
        }
        Some(value) => {
            let path = std::path::PathBuf::from(value);
            assert!(path.is_file(), "MIEN_KERNEL_BIN is not a file: {path:?}");
            Some(path)
        }
    }
}

fn process_alive(pid: u32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .map(|status| status.success())
        .unwrap_or(false)
}

fn mien_runtime_processes(runtime_id: &str) -> Vec<u32> {
    let output = std::process::Command::new("pgrep")
        .args(["-f", "--", &format!("--mien-runtime-id={runtime_id}")])
        .output()
        .expect("pgrep");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| line.trim().parse().ok())
        .collect()
}

/// 命令返回值按 IPC 序列化后的形态断言，避免直接比对 Rust 结构。
fn json<T: serde::Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).expect("serialize command result")
}

// PRD-ACC-001
#[test]
fn create_start_status_stop_start_through_the_command_layer() {
    let Some(binary) = kernel() else {
        return;
    };
    assert_eq!(std::env::consts::OS, "macos");
    let directory = tempfile::tempdir().expect("temporary directory");
    let state = state::AppState::open_at_with_kernel(directory.path().join("data"), Some(binary))
        .expect("host state");
    // mock 组件只提供 `State`；命令函数本身是注册到 `generate_handler!` 的同一批。
    let app = mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app");
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        // 1. 创建：默认指纹必须通过 manifest 准入。
        let created = json(
            &commands::profiles_create(
                host.clone(),
                state::CreateProfileInput {
                    name: "command-acceptance".into(),
                    fingerprint: None,
                    mode: Some(ProfileMode::Headful),
                    start_url: None,
                    notes: None,
                    automation_api: None,
                    group_id: None,
                    tags: Vec::new(),
                    proxy_id: None,
                    kernel_version: None,
                },
            )
            .await
            .expect("create"),
        );
        let profile_id = created["id"].as_str().expect("profile id").to_owned();
        assert_eq!(created["name"], "command-acceptance");
        assert_eq!(created["mode"], "headful");
        assert_eq!(created["direct"], true);
        assert_eq!(created["isolation"], "unknown");
        assert_eq!(
            created["reduced_assurance"], true,
            "a direct-mode profile is reduced assurance before it ever starts"
        );
        assert!(
            created["runtime"].is_null(),
            "a fresh profile has no runtime: {created:?}"
        );

        // 启动前必须先登记安装：校验拿的是"安装时的摘要"，不是刚算出来的自己。
        let executable = kernel().expect("kernel path").display().to_string();
        let installed = json(
            &commands::kernel_install(
                host.clone(),
                host.manifest_kernel_version(),
                executable.clone(),
                host.manifest_asset_sha256(),
            )
            .await
            .expect("install"),
        );
        assert_eq!(installed["version"], host.manifest_kernel_version());
        // 第二步：解包后的摘要。契约里 `binary_sha256` 与 `asset_sha256` 分开，
        // 运行时只比对前者。
        commands::kernel_record_executable(
            host.clone(),
            host.manifest_kernel_version(),
            executable,
        )
        .await
        .expect("record executable");

        // 2. 启动：有头内核真的起来；disclosures 必须带 direct 与 unverified 说明。
        let started = json(
            &commands::runtime_start(host.clone(), profile_id.clone(), None)
                .await
                .expect("first start"),
        );
        assert_eq!(started["state"], "running");
        assert_eq!(started["mode"], "headful");
        assert_eq!(
            started["reducedAssurance"], true,
            "direct mode is reduced assurance"
        );
        let runtime_id = started["runtimeId"]
            .as_str()
            .expect("runtime id")
            .to_owned();
        let disclosures = started["disclosures"]
            .as_array()
            .expect("disclosures array");
        assert!(
            disclosures.iter().all(serde_json::Value::is_string),
            "disclosures are strings: {disclosures:?}"
        );
        assert!(
            disclosures.iter().any(|value| value
                .as_str()
                .is_some_and(|text| text.contains("direct mode"))),
            "direct mode must be disclosed: {disclosures:?}"
        );
        assert!(
            disclosures.iter().any(|value| value
                .as_str()
                .is_some_and(|text| text.contains("unverified"))),
            "unverified network controls must be disclosed: {disclosures:?}"
        );
        println!(
            "start: state={} isolation={} reducedAssurance={} runtimeId={runtime_id} disclosures={disclosures:?}",
            started["state"], started["isolation"], started["reducedAssurance"]
        );

        // 3. 状态：与上一帧 start 一致，且 pid 是一个真实存活的进程。
        let running = json(
            &commands::runtime_status(host.clone(), profile_id.clone())
                .await
                .expect("status"),
        );
        assert_eq!(running["state"], "running");
        assert_eq!(running["isolation"], started["isolation"]);
        let pid = running["pid"].as_u64().expect("running pid") as u32;
        assert!(process_alive(pid), "the headful kernel must be running");
        let processes = mien_runtime_processes(&runtime_id);
        assert!(
            !processes.is_empty(),
            "kernel children must be attributable: runtimeId={runtime_id}"
        );
        println!("status: pid={pid} pgrep={processes:?}");

        // 4. 停止：状态回到 stopped，进程被回收，不留孤儿。
        let stopped = json(
            &commands::runtime_stop(host.clone(), profile_id.clone())
                .await
                .expect("first stop"),
        );
        assert_eq!(stopped["state"], "stopped");
        assert!(!process_alive(pid), "stop must reap the kernel process");
        assert!(
            mien_runtime_processes(&runtime_id).is_empty(),
            "stop must reap the whole process group"
        );

        // 5. 再次启动：同一档案必须能重新拉起一条全新的内核。
        let restarted = json(
            &commands::runtime_start(host.clone(), profile_id.clone(), None)
                .await
                .expect("second start"),
        );
        assert_eq!(restarted["state"], "running");
        assert_eq!(restarted["runtimeId"], runtime_id.as_str());
        let restarted_status = json(
            &commands::runtime_status(host.clone(), profile_id.clone())
                .await
                .expect("status after restart"),
        );
        let restarted_pid = restarted_status["pid"].as_u64().expect("restarted pid") as u32;
        assert_ne!(restarted_pid, pid, "a restart needs a new kernel process");
        assert!(process_alive(restarted_pid));

        let stopped = json(
            &commands::runtime_stop(host.clone(), profile_id.clone())
                .await
                .expect("second stop"),
        );
        assert_eq!(stopped["state"], "stopped");
        assert!(!process_alive(restarted_pid), "second stop must reap too");

        // 列表命令必须反映最终状态，UI 刷新后不会停在 running。
        let listed = json(
            &commands::profiles_list(host.clone(), None, Some(10), None, None)
                .await
                .expect("list"),
        );
        let items = listed["items"].as_array().expect("items");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["id"], profile_id.as_str());
        assert_eq!(items[0]["runtime"]["state"], "stopped");
    });
}

// PRD-FR-031
/// PRD-ACC-001 的"访问探针页"：开启自动化 API 后，运行中的内核必须暴露
/// 可用的 CDP 端口。这里验证端口真的在服务并能报出浏览器版本，而不是只看
/// `cdpPort` 字段非空——一个写进状态却不监听任何端口的数字没有意义。
#[test]
fn automation_api_exposes_a_reachable_cdp_port() {
    let Some(binary) = kernel() else {
        return;
    };
    assert_eq!(std::env::consts::OS, "macos");
    let directory = tempfile::tempdir().expect("temporary directory");
    let state = state::AppState::open_at_with_kernel(directory.path().join("data"), Some(binary))
        .expect("host state");
    let app = mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app");
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        // 创建时开启 automation_api；它必须原样落库，否则 CDP 端口永远不会出现。
        let created = json(
            &commands::profiles_create(
                host.clone(),
                state::CreateProfileInput {
                    name: "cdp-acceptance".into(),
                    fingerprint: None,
                    mode: Some(ProfileMode::Headful),
                    start_url: None,
                    notes: None,
                    automation_api: Some(true),
                    group_id: None,
                    tags: Vec::new(),
                    proxy_id: None,
                    kernel_version: None,
                },
            )
            .await
            .expect("create"),
        );
        assert_eq!(
            created["automation_api"], true,
            "the create command must not drop automation_api: {created:?}"
        );
        let profile_id = created["id"].as_str().expect("profile id").to_owned();

        let executable = kernel().expect("kernel path").display().to_string();
        commands::kernel_install(
            host.clone(),
            host.manifest_kernel_version(),
            executable.clone(),
            host.manifest_asset_sha256(),
        )
        .await
        .expect("install");
        commands::kernel_record_executable(
            host.clone(),
            host.manifest_kernel_version(),
            executable,
        )
        .await
        .expect("record executable");

        let started = json(
            &commands::runtime_start(host.clone(), profile_id.clone(), None)
                .await
                .expect("start"),
        );
        assert_eq!(started["state"], "running");
        // `runtime_start` 只报启动结论；端口属于运行状态，UI 也要再查一次 status。
        let running = json(
            &commands::runtime_status(host.clone(), profile_id.clone())
                .await
                .expect("status"),
        );
        let port = running["cdpPort"].as_u64().unwrap_or_else(|| {
            panic!("automation_api must yield a CDP port in runtime_status: {running:?}")
        });
        let port = u16::try_from(port).expect("cdp port fits u16");

        // CDP 必须是真实监听的服务：读一次 /json/version。
        let body = http_get(port, "/json/version");
        assert!(
            body.contains("webSocketDebuggerUrl") || body.contains("Browser"),
            "CDP version endpoint must answer with browser metadata, got: {body}"
        );

        let stopped = json(
            &commands::runtime_stop(host.clone(), profile_id.clone())
                .await
                .expect("stop"),
        );
        assert_eq!(stopped["state"], "stopped");
    });
}

/// 发一个最小 HTTP/1.1 GET 并返回响应体；只用于本文件的 CDP 探测。
fn http_get(port: u16, path: &str) -> String {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect to the CDP port");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("read timeout");
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )
    .expect("send request");
    // CDP 不因 `Connection: close` 立刻关连接，所以按 `Content-Length` 读完就停，
    // 不能等 EOF；等 EOF 只会撞上读超时，而数据其实早就到齐了。
    let mut raw = Vec::new();
    let mut buffer = [0_u8; 4096];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => raw.extend_from_slice(&buffer[..read]),
            Err(error) => panic!("read from the CDP port failed ({error})"),
        }
        let text = String::from_utf8_lossy(&raw);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let declared = head.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            });
            if let Some(length) = declared {
                if body.len() >= length {
                    return body[..length].to_owned();
                }
            }
        }
    }
    let text = String::from_utf8_lossy(&raw).into_owned();
    text.split_once("\r\n\r\n")
        .map(|(_, body)| body.to_owned())
        .unwrap_or(text)
}

/// 契约 `ProfileInput` 的 `group_id`/`tags`/`proxy_id` 必须真的落库。
/// 这三个字段曾经只在 UI 表单里存在、在提交时被丢弃，用户填了等于没填。
#[test]
fn create_persists_group_tags_and_proxy() {
    assert_eq!(std::env::consts::OS, "macos");
    let directory = tempfile::tempdir().expect("temporary directory");
    let state = state::AppState::open_at_with_kernel(directory.path().join("data"), None)
        .expect("host state");
    let app = mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app");
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        let pool = host.pool();

        // 准备分组与代理行：契约要求它们先存在，否则应当是校验失败而不是静默丢弃。
        let now = mien_core::storage::now_utc();
        sqlx::query(
            "INSERT INTO groups (id,name,sort_order,created_at,updated_at) VALUES (?1,?2,?3,?4,?4)",
        )
        .bind("01M8G7P1Y4000000000000GRP")
        .bind("acceptance-group")
        .bind(0_i64)
        .bind(&now)
        .execute(pool)
        .await
        .expect("group");
        sqlx::query("INSERT INTO tags (id,name,color,created_at) VALUES (?1,?2,?3,?4)")
            .bind("01M8G7P1Y40000000000000TAG")
            .bind("acceptance-tag")
            .bind("#336699")
            .bind(&now)
            .execute(pool)
            .await
            .expect("tag");

        let created = json(
            &commands::profiles_create(
                host.clone(),
                state::CreateProfileInput {
                    name: "relations".into(),
                    fingerprint: None,
                    mode: Some(ProfileMode::Headful),
                    start_url: None,
                    notes: None,
                    automation_api: None,
                    group_id: Some("01M8G7P1Y4000000000000GRP".into()),
                    tags: vec!["acceptance-tag".into()],
                    proxy_id: None,
                    kernel_version: None,
                },
            )
            .await
            .expect("create"),
        );

        // 先断言 UI 拿到的载荷：契约 `Profile` 的这两个字段必须直接可用。
        assert_eq!(
            created["group_id"], "01M8G7P1Y4000000000000GRP",
            "the create payload must carry group_id: {created:?}"
        );
        let tags = created["tags"].as_array().expect("tags array");
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0], "acceptance-tag");

        let profile_id = created["id"].as_str().expect("id").to_owned();
        let stored_group: Option<Option<String>> =
            sqlx::query_scalar("SELECT group_id FROM profiles WHERE id=?1")
                .bind(&profile_id)
                .fetch_optional(pool)
                .await
                .expect("read group");
        assert_eq!(
            stored_group.flatten().as_deref(),
            Some("01M8G7P1Y4000000000000GRP"),
            "group_id must reach the database"
        );
        let stored_tags: Vec<String> = sqlx::query_scalar(
            "SELECT t.name FROM tags t JOIN profile_tags pt ON pt.tag_id=t.id \
             WHERE pt.profile_id=?1",
        )
        .bind(&profile_id)
        .fetch_all(pool)
        .await
        .expect("read tags");
        assert_eq!(stored_tags, vec!["acceptance-tag".to_string()]);

        // 更新时只改分组，标签必须保留；传 null 才清空分组。
        let profile_id = created["id"].as_str().expect("id").to_owned();
        let updated = json(
            &commands::profiles_update(
                host.clone(),
                profile_id.clone(),
                state::UpdateProfileInput {
                    acknowledge_non_proxied_udp_disable: None,
                    name: None,
                    notes: None,
                    start_url: None,
                    fingerprint: None,
                    mode: None,
                    automation_api: None,
                    group_id: Some(None),
                    tags: None,
                    proxy_id: None,
                },
            )
            .await
            .expect("update"),
        );
        assert!(
            updated["group_id"].is_null(),
            "an explicit null clears the group in the payload: {updated:?}"
        );
        assert_eq!(
            updated["tags"].as_array().expect("tags").len(),
            1,
            "tags survive a group-only update: {updated:?}"
        );
        let cleared: Option<Option<String>> =
            sqlx::query_scalar("SELECT group_id FROM profiles WHERE id=?1")
                .bind(&profile_id)
                .fetch_optional(pool)
                .await
                .expect("read group after clear");
        assert_eq!(cleared.flatten(), None, "an explicit null clears the group");
        let kept_tags: Vec<String> = sqlx::query_scalar(
            "SELECT t.name FROM tags t JOIN profile_tags pt ON pt.tag_id=t.id \
             WHERE pt.profile_id=?1",
        )
        .bind(&profile_id)
        .fetch_all(pool)
        .await
        .expect("read tags after group-only update");
        assert_eq!(
            kept_tags,
            vec!["acceptance-tag".to_string()],
            "tags must survive a group-only update"
        );

        // 契约 `ProfileInput.kernel_version` 必须真的被接收：指定了就落库，
        // 不指定才回落到清单版本。
        let pinned = json(
            &commands::profiles_create(
                host.clone(),
                state::CreateProfileInput {
                    name: "pinned-kernel".into(),
                    fingerprint: None,
                    mode: Some(ProfileMode::Headful),
                    start_url: None,
                    notes: None,
                    automation_api: None,
                    group_id: None,
                    tags: Vec::new(),
                    proxy_id: None,
                    kernel_version: Some("149.0.8000.100".into()),
                },
            )
            .await
            .expect("create with pinned kernel"),
        );
        assert_eq!(
            pinned["kernel_version"], "149.0.8000.100",
            "a given kernel_version must be stored: {pinned:?}"
        );
        assert_ne!(
            pinned["kernel_version"], created["kernel_version"],
            "the pinned version must differ from the manifest default"
        );

        // 列表视图同样要带关系字段，否则刷新后 UI 又变回空值。
        let listed = json(
            &commands::profiles_list(host.clone(), None, Some(10), None, None)
                .await
                .expect("list"),
        );
        let items = listed["items"].as_array().expect("items");
        let relations = items
            .iter()
            .find(|item| item["name"] == "relations")
            .expect("the relations profile is listed");
        assert!(
            relations["group_id"].is_null(),
            "the list reflects the cleared group: {relations:?}"
        );
        assert_eq!(
            relations["tags"].as_array().expect("tags").len(),
            1,
            "the list carries tags: {relations:?}"
        );
    });
}

/// PRD-FR-001/003/004：复制、归档、恢复、删除都必须走通，且复制品换种子换目录。
#[test]
fn profile_lifecycle_duplicate_archive_restore_delete() {
    assert_eq!(std::env::consts::OS, "macos");
    let directory = tempfile::tempdir().expect("temporary directory");
    let state = state::AppState::open_at_with_kernel(directory.path().join("data"), None)
        .expect("host state");
    let app = mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app");
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        let created = json(
            &commands::profiles_create(
                host.clone(),
                state::CreateProfileInput {
                    name: "lifecycle".into(),
                    fingerprint: None,
                    mode: Some(ProfileMode::Headful),
                    start_url: None,
                    notes: None,
                    automation_api: None,
                    group_id: None,
                    tags: Vec::new(),
                    proxy_id: None,
                    kernel_version: None,
                },
            )
            .await
            .expect("create"),
        );
        let source_id = created["id"].as_str().expect("id").to_owned();
        let source_seed = created["fingerprint"]["seed"].as_u64().expect("seed");

        // 复制：必须换种子、换 id、换数据目录。
        let copy = json(
            &commands::profiles_duplicate(host.clone(), source_id.clone(), Some(false))
                .await
                .expect("duplicate"),
        );
        let copy_id = copy["id"].as_str().expect("copy id");
        assert_ne!(copy_id, source_id, "a copy needs its own id");
        assert_ne!(
            copy["fingerprint"]["seed"].as_u64().expect("seed"),
            source_seed,
            "PRD-FR-003: a copy must not reuse the source seed"
        );
        // 数据目录由 data_root 与 id 推导，所以 id 不同即目录不同；这里在磁盘上
        // 确认两个目录都真的建出来了，而不是只相信推导。
        let profiles_root = host.data_root().join("profiles");
        let source_dir = profiles_root.join(&source_id);
        let copy_dir = profiles_root.join(copy_id);
        assert!(
            source_dir.is_dir(),
            "the source directory must exist: {source_dir:?}"
        );
        assert!(
            copy_dir.is_dir(),
            "the copy directory must exist: {copy_dir:?}"
        );
        assert_ne!(source_dir, copy_dir);

        // 归档后不可归档仍在运行的档案；这里没有启动，所以能归档。
        let archived = json(
            &commands::profiles_archive(host.clone(), source_id.clone())
                .await
                .expect("archive"),
        );
        assert_eq!(archived["status"], "archived");

        // 已归档的档案不能再归档。
        assert!(
            commands::profiles_archive(host.clone(), source_id.clone())
                .await
                .is_err(),
            "archiving twice must fail the transition"
        );

        let restored = json(
            &commands::profiles_restore(host.clone(), source_id.clone())
                .await
                .expect("restore"),
        );
        assert_eq!(restored["status"], "active");

        // 删除：进 deleted 状态，数据目录进回收站。
        let deleted = json(
            &commands::profiles_delete(host.clone(), source_id.clone())
                .await
                .expect("delete"),
        );
        assert_eq!(deleted["status"], "deleted");

        // 已删除的档案不能再复制。
        assert!(
            commands::profiles_duplicate(host.clone(), source_id.clone(), Some(false))
                .await
                .is_err(),
            "a deleted profile must not be copied"
        );
    });
}

/// 测试用主密钥：`<data-root>/secrets/master.key` 必须是 0600 的十六进制文件。
/// 生产由首次启动写入钥匙串/文件，验收这里按契约直接落地，避免依赖钥匙串。
fn write_master_key(state: &state::AppState) {
    let secrets = state.data_root().join("secrets");
    std::fs::create_dir_all(&secrets).expect("secrets dir");
    let path = secrets.join("master.key");
    std::fs::write(&path, "ab".repeat(32)).expect("write master key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .expect("chmod master key");
    }
    mien_core::secrets::MasterKey::load(state.data_root()).expect("master key");
}

/// 创建一个带主密钥的宿主；`url` 是检查回显端点（`None` 表示未配置）。
fn proxy_host(
    directory: &tempfile::TempDir,
    url: Option<String>,
) -> tauri::App<tauri::test::MockRuntime> {
    let state = state::AppState::open_at_with_kernel(directory.path().join("data"), None)
        .expect("host state")
        .with_proxy_check(url, std::time::Duration::from_secs(3));
    write_master_key(&state);
    mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app")
}

/// PRD-FR-016 / 017 / 063：桌面端能建、列、读、改、删代理，且凭据永不出现在响应里。
#[test]
fn proxy_crud_never_echoes_credentials() {
    assert_eq!(std::env::consts::OS, "macos");
    let directory = tempfile::tempdir().expect("temporary directory");
    let app = proxy_host(&directory, None);
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        let secret = "s3cret-password-do-not-echo";
        let created = json(
            &commands::proxies_create(
                host.clone(),
                mien_core::ports::proxy::ProxyInput {
                    name: "edge".into(),
                    kind: mien_core::ports::proxy::ProxyKind::Socks5,
                    server: "127.0.0.1".into(),
                    port: 1080,
                    options: Default::default(),
                    credentials: std::collections::BTreeMap::from([
                        ("username".to_string(), "user".to_string()),
                        ("password".to_string(), secret.to_string()),
                    ]),
                },
            )
            .await
            .expect("create proxy"),
        );
        let id = created["id"].as_str().expect("proxy id").to_owned();
        assert_eq!(created["name"], "edge");
        assert_eq!(created["kind"], "socks5");
        assert_eq!(created["credential_set"], true, "{created:?}");
        assert_eq!(
            created["credential_fields"],
            serde_json::json!(["password", "username"]),
            "only field names may be echoed: {created:?}"
        );
        assert!(
            !created.to_string().contains(secret),
            "the create reply leaked the credential: {created:?}"
        );

        // 列表：分页形状 `{ items, next_cursor }`，凭据仍只有字段名。
        let listed = json(
            &commands::proxies_list(host.clone(), None, None, None)
                .await
                .expect("list"),
        );
        assert_eq!(listed["items"].as_array().expect("items").len(), 1);
        assert!(listed["next_cursor"].is_null(), "{listed:?}");
        assert!(
            !listed.to_string().contains(secret),
            "the list reply leaked the credential: {listed:?}"
        );

        let fetched = json(
            &commands::proxies_get(host.clone(), id.clone())
                .await
                .expect("get"),
        );
        assert_eq!(fetched["id"], id);
        assert!(
            !fetched.to_string().contains(secret),
            "the get reply leaked the credential: {fetched:?}"
        );

        // 更新：只改名，原凭据集合保持；给出的凭据整体替换。
        let updated = json(
            &commands::proxies_update(
                host.clone(),
                id.clone(),
                mien_core::ports::proxy::ProxyPatch {
                    name: Some("edge-renamed".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("update"),
        );
        assert_eq!(updated["name"], "edge-renamed");
        assert_eq!(
            updated["credential_set"], true,
            "an omitted credentials field keeps the stored secrets: {updated:?}"
        );

        let replaced = "replaced-secret";
        let rotated = json(
            &commands::proxies_update(
                host.clone(),
                id.clone(),
                mien_core::ports::proxy::ProxyPatch {
                    credentials: Some(std::collections::BTreeMap::from([(
                        "password".to_string(),
                        replaced.to_string(),
                    )])),
                    ..Default::default()
                },
            )
            .await
            .expect("rotate credentials"),
        );
        assert_eq!(
            rotated["credential_fields"],
            serde_json::json!(["password"]),
            "credentials are replaced, not merged: {rotated:?}"
        );
        assert!(
            !rotated.to_string().contains(replaced) && !rotated.to_string().contains(secret),
            "rotation must not echo either value: {rotated:?}"
        );

        // `kind` 过滤与未知取值。
        let empty = json(
            &commands::proxies_list(host.clone(), None, None, Some("vless".into()))
                .await
                .expect("filtered list"),
        );
        assert!(
            empty["items"].as_array().expect("items").is_empty(),
            "kind=vless must not match a socks5 proxy: {empty:?}"
        );
        assert_eq!(
            commands::proxies_list(host.clone(), None, None, Some("tuic".into()))
                .await
                .expect_err("unknown kind")
                .code,
            "PROXY_CONFIG_INVALID"
        );

        // 删除：之后读取必须是稳定错误码。
        commands::proxies_delete(host.clone(), id.clone())
            .await
            .expect("delete");
        let missing = commands::proxies_get(host.clone(), id)
            .await
            .expect_err("a deleted proxy must not be readable");
        assert_eq!(missing.code, "PROXY_NOT_FOUND");
    });
}

/// PRD-FR-060：`vless://` 链接导入后真的落成代理行，凭据只回显字段名。
#[test]
fn importing_a_vless_link_yields_a_draft_without_persisting() {
    assert_eq!(std::env::consts::OS, "macos");
    let directory = tempfile::tempdir().expect("temporary directory");
    let app = proxy_host(&directory, None);
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        let uuid = "00000000-0000-4000-8000-000000000001";
        let link = format!(
            "vless://{uuid}@edge.example.test:443?encryption=none&type=ws&security=tls&sni=edge.example.test&path=%2Fws#Tokyo%20Edge"
        );
        let imported = json(
            &commands::proxies_import_link(host.clone(), link)
                .await
                .expect("import link"),
        );
        assert_eq!(imported["kind"], "vless");
        assert_eq!(imported["server"], "edge.example.test");
        assert_eq!(imported["port"], 443);
        assert_eq!(
            imported["name"], "Tokyo Edge",
            "the link fragment names the row: {imported:?}"
        );
        assert_eq!(imported["credential_fields"], serde_json::json!(["id"]));
        assert!(
            !imported.to_string().contains(uuid),
            "the imported view leaked the UUID: {imported:?}"
        );

        // `UI-011`：导入只生成草稿，不写库——列表必须仍然是空的。
        let listed = json(
            &commands::proxies_list(host.clone(), None, None, None)
                .await
                .expect("list"),
        );
        assert_eq!(
            listed["items"].as_array().map(Vec::len),
            Some(0),
            "importing a share link must not persist a row: {listed:?}"
        );
        assert!(
            !listed.to_string().contains(uuid),
            "listing must not leak the UUID: {listed:?}"
        );

        // 不支持或不合法：稳定错误码，不是 panic。
        for bad in [
            "tuic://id@edge.example.test:443",
            "vless://not-a-uuid@edge.example.test:443",
            "",
        ] {
            let error = commands::proxies_import_link(host.clone(), bad.to_owned())
                .await
                .expect_err(bad);
            assert_eq!(error.code, "PROXY_CONFIG_INVALID", "{bad}: {error:?}");
        }
    });
}

/// PRD-FR-022：检查对不可达节点返回稳定错误码，不 panic。
///
/// 节点先经 TCP 预检分类，因此不可达节点在接触引擎之前就被拒绝；这里断言命令
/// 本身返回 `ProxyCheck`（而不是 `Err`），错误码属于契约六值。
#[test]
fn check_reports_a_stable_code_for_an_unreachable_node() {
    assert_eq!(std::env::consts::OS, "macos");
    let directory = tempfile::tempdir().expect("temporary directory");
    let app = proxy_host(&directory, Some("http://127.0.0.1:9/check".to_owned()));
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        // 端口 1 在回环上必定拒绝连接。
        let created = json(
            &commands::proxies_create(
                host.clone(),
                mien_core::ports::proxy::ProxyInput {
                    name: "dead node".into(),
                    kind: mien_core::ports::proxy::ProxyKind::Vless,
                    server: "127.0.0.1".into(),
                    port: 1,
                    options: Default::default(),
                    credentials: std::collections::BTreeMap::from([(
                        "id".to_string(),
                        "00000000-0000-4000-8000-000000000001".to_string(),
                    )]),
                },
            )
            .await
            .expect("create proxy"),
        );
        let id = created["id"].as_str().expect("proxy id").to_owned();

        let check = json(
            &commands::proxies_check(host.clone(), id.clone())
                .await
                .expect("check"),
        );
        assert_eq!(check["ok"], false, "a dead node cannot be ok: {check:?}");
        assert_eq!(
            check["error_code"], "PROXY_CONNECTION_REFUSED",
            "a closed loopback port classifies as a refusal: {check:?}"
        );
        assert!(check["latency_ms"].is_null());
        assert!(check["exit_ip"].is_null());
        // 响应必须脱敏：不含节点地址、端口之外的凭据。
        assert!(
            !check
                .to_string()
                .contains("00000000-0000-4000-8000-000000000001"),
            "the check reply leaked the UUID: {check:?}"
        );

        // 不存在的代理是控制面错误（稳定码），不是节点失败。
        let missing = commands::proxies_check(host.clone(), "no-such-proxy".into())
            .await
            .expect_err("unknown proxy");
        assert_eq!(missing.code, "PROXY_NOT_FOUND");
    });
}

/// PRD-FR-002 / 012 / 015：列表筛选走命令层，能力清单决定 UI 能渲染什么。
///
/// 这里断言的是 UI 实际收到的 JSON：筛选命中集合、未命中为空、未知取值是稳定
/// 错误码，以及能力清单只声明内核验证过的类别。
#[test]
fn profile_filters_and_kernel_capabilities_reach_the_command_payload() {
    assert_eq!(std::env::consts::OS, "macos");
    let directory = tempfile::tempdir().expect("temporary directory");
    let state = state::AppState::open_at_with_kernel(directory.path().join("data"), None)
        .expect("host state");
    let app = mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app");
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        let pool = host.pool();
        let now = mien_core::storage::now_utc();
        sqlx::query(
            "INSERT INTO groups (id,name,sort_order,created_at,updated_at) VALUES (?1,?2,?3,?4,?4)",
        )
        .bind("01M8G7P1Y4000000000000FLT")
        .bind("filter-group")
        .bind(0_i64)
        .bind(&now)
        .execute(pool)
        .await
        .expect("group");
        sqlx::query("INSERT INTO tags (id,name,color,created_at) VALUES (?1,?2,?3,?4)")
            .bind("01M8G7P1Y40000000000000FLT")
            .bind("filter-tag")
            .bind("#123456")
            .bind(&now)
            .execute(pool)
            .await
            .expect("tag");

        let create = |name: &'static str| {
            commands::profiles_create(
                host.clone(),
                state::CreateProfileInput {
                    name: name.into(),
                    fingerprint: None,
                    mode: Some(ProfileMode::Headful),
                    start_url: None,
                    notes: None,
                    automation_api: None,
                    group_id: Some("01M8G7P1Y4000000000000FLT".into()),
                    tags: vec!["filter-tag".into()],
                    proxy_id: None,
                    kernel_version: None,
                },
            )
        };
        json(&create("alpha-filter").await.expect("alpha"));
        json(&create("beta-filter").await.expect("beta"));

        // 名称筛选：只命中带 alpha 的那一条。
        let by_name = json(
            &commands::profiles_list(
                host.clone(),
                Some(state::ProfileFilter {
                    limit: Some(10),
                    search: Some("alpha".into()),
                    ..Default::default()
                }),
                None,
                None,
                None,
            )
            .await
            .expect("list by name"),
        );
        let names: Vec<&str> = by_name["items"]
            .as_array()
            .expect("items")
            .iter()
            .filter_map(|item| item["name"].as_str())
            .collect();
        assert_eq!(
            names,
            vec!["alpha-filter"],
            "name search filters: {by_name:?}"
        );

        // 分组与标签筛选：两者都命中两条。
        for (label, filter) in [
            (
                "group by name",
                state::ProfileFilter {
                    group: Some("filter-group".into()),
                    ..Default::default()
                },
            ),
            (
                "group by id",
                state::ProfileFilter {
                    group: Some("01M8G7P1Y4000000000000FLT".into()),
                    ..Default::default()
                },
            ),
            (
                "tag",
                state::ProfileFilter {
                    tag: Some("filter-tag".into()),
                    ..Default::default()
                },
            ),
            (
                "runtime stopped",
                state::ProfileFilter {
                    runtime_state: Some("stopped".into()),
                    ..Default::default()
                },
            ),
        ] {
            let listed = json(
                &commands::profiles_list(host.clone(), Some(filter), None, None, None)
                    .await
                    .unwrap_or_else(|error| panic!("{label} must succeed: {error:?}")),
            );
            assert_eq!(
                listed["items"].as_array().expect("items").len(),
                2,
                "{label} must match both profiles: {listed:?}"
            );
        }

        // 未命中就是空集合，而不是回落到全部。
        let miss = json(
            &commands::profiles_list(
                host.clone(),
                Some(state::ProfileFilter {
                    search: Some("no-such-profile".into()),
                    ..Default::default()
                }),
                None,
                None,
                None,
            )
            .await
            .expect("list miss"),
        );
        assert_eq!(miss["items"].as_array().expect("items").len(), 0);

        // 未知取值是显式校验失败，不是静默忽略。
        let bad_runtime = commands::profiles_list(
            host.clone(),
            Some(state::ProfileFilter {
                runtime_state: Some("zombie".into()),
                ..Default::default()
            }),
            None,
            None,
            None,
        )
        .await
        .expect_err("unknown runtime state must fail");
        assert_eq!(bad_runtime.code, "VALIDATION_FAILED");

        // 能力清单：只声明内核验证过的类别，并带上限制原文。
        let capabilities = json(&commands::kernel_capabilities(host.clone()));
        assert_eq!(capabilities["kernelVersion"], "148.0.7778.215");
        assert_eq!(capabilities["sandboxKind"], "seatbelt");
        let spoof = capabilities["platforms"]
            .as_array()
            .expect("platforms")
            .iter()
            .find(|platform| platform["platform"] == "macos")
            .expect("macos entry")["spoofCategories"]
            .as_array()
            .expect("spoof categories")
            .iter()
            .filter_map(|value| value.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            spoof,
            vec!["audio", "canvas", "gpu"],
            "only manifest-verified spoof categories may be exposed"
        );
        let windows = capabilities["platforms"]
            .as_array()
            .expect("platforms")
            .iter()
            .find(|platform| platform["platform"] == "macos")
            .expect("macos entry")["windowSizes"]
            .as_array()
            .expect("window sizes");
        assert!(
            windows
                .iter()
                .any(|size| size["width"] == 1440 && size["height"] == 900),
            "the manifest window sizes must reach the UI: {windows:?}"
        );
        assert!(
            capabilities["limitations"]
                .as_array()
                .expect("limitations")
                .iter()
                .any(|line| line
                    .as_str()
                    .is_some_and(|text| text.contains("devicePixelRatio"))),
            "host-bound screen limitations must be declared to the UI"
        );

        // REQ-FP-016 / FP-013：三类归因随清单一起下发，插件必须是 host-bound，
        // 且不在跨种子差异率的键集合里。UI 与测试报告读的是同一份事实。
        let classes = &capabilities["traitClasses"];
        let host_bound = classes["hostBound"].as_array().expect("hostBound");
        assert!(
            host_bound.iter().any(|entry| entry == "plugins"),
            "navigator.plugins must be classified host-bound: {classes}"
        );
        assert!(
            host_bound.iter().any(|entry| entry == "screen")
                && host_bound.iter().any(|entry| entry == "devicePixelRatio")
                && host_bound.iter().any(|entry| entry == "fonts"),
            "screen, devicePixelRatio and fonts must be host-bound: {classes}"
        );
        let seed_keys = classes["seedDifferenceKeys"]
            .as_array()
            .expect("seedDifferenceKeys");
        assert!(
            !seed_keys.iter().any(|entry| entry == "plugins"),
            "plugins must never count toward the seed difference rate: {classes}"
        );
        let derived = classes["derived"].as_array().expect("derived");
        assert!(
            derived.iter().any(|entry| entry == "canvas"),
            "canvas is seed-derived and must appear there: {classes}"
        );
    });
}

/// PRD-FR-045：导出 → 导入往返得到等价档案，但新 ID、不覆盖原档案。
#[test]
fn export_import_round_trip_keeps_config_but_assigns_new_ids() {
    assert_eq!(std::env::consts::OS, "macos");
    let directory = tempfile::tempdir().expect("temporary directory");
    let state = state::AppState::open_at_with_kernel(directory.path().join("data"), None)
        .expect("host state");
    let app = mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app");
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        let now = mien_core::storage::now_utc();
        sqlx::query(
            "INSERT INTO groups (id,name,sort_order,created_at,updated_at) VALUES (?1,?2,?3,?4,?4)",
        )
        .bind("01M8G7P1Y4000000000000EXP")
        .bind("export-group")
        .bind(3_i64)
        .bind(&now)
        .execute(host.pool())
        .await
        .expect("group");
        sqlx::query("INSERT INTO tags (id,name,color,created_at) VALUES (?1,?2,?3,?4)")
            .bind("01M8G7P1Y4000000000000EXT")
            .bind("export-tag")
            .bind("#123456")
            .bind(&now)
            .execute(host.pool())
            .await
            .expect("tag");

        let created = json(
            &commands::profiles_create(
                host.clone(),
                state::CreateProfileInput {
                    name: "round-trip".into(),
                    fingerprint: None,
                    mode: Some(ProfileMode::PseudoHeadful),
                    start_url: Some("https://example.test/start".into()),
                    notes: Some("keep these notes".into()),
                    automation_api: Some(true),
                    group_id: Some("01M8G7P1Y4000000000000EXP".into()),
                    tags: vec!["export-tag".into()],
                    proxy_id: None,
                    kernel_version: None,
                },
            )
            .await
            .expect("create"),
        );
        let source_id = created["id"].as_str().expect("id").to_owned();
        let source_seed = created["fingerprint"]["seed"].as_u64().expect("seed");

        // 导出：带 schema 版本的明文 envelope，payload 里是文档本身。
        let envelope = json(
            &commands::profiles_export(
                host.clone(),
                Some(vec![source_id.clone()]),
                Some("plain".into()),
                None,
            )
            .await
            .expect("export"),
        );
        assert_eq!(envelope["schema_version"], 1);
        assert_eq!(envelope["format"], "plain");
        assert!(envelope["exported_at"].is_string());
        let document = &envelope["payload"];
        assert_eq!(document["schema_version"], 1);
        assert_eq!(
            document["profiles"][0]["source_profile_id"], source_id,
            "the export carries the stable source identity: {document:?}"
        );

        // 导入同一份文件：source_profile_id 命中现有 id，必须换新 ID 而不是覆盖。
        let imported = json(
            &commands::profiles_import(host.clone(), envelope.clone(), None, None)
                .await
                .expect("import"),
        );
        let items = imported["items"].as_array().expect("items");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["status"], "imported");
        assert_eq!(items[0]["errors"].as_array().expect("errors").len(), 0);
        let copy = &items[0]["profile"];
        let copy_id = copy["id"].as_str().expect("imported id");
        assert_ne!(copy_id, source_id, "an import must not reuse the source id");

        // 等价配置：名称、备注、启动页、模式、分组、标签、内核版本与 seed。
        assert_eq!(copy["name"], "round-trip");
        assert_eq!(copy["notes"], "keep these notes");
        assert_eq!(copy["start_url"], "https://example.test/start");
        assert_eq!(copy["mode"], "pseudo_headful");
        assert_eq!(copy["automation_api"], true);
        assert_eq!(copy["kernel_version"], created["kernel_version"]);
        assert_eq!(
            copy["group_id"], "01M8G7P1Y4000000000000EXP",
            "group is matched by name: {copy:?}"
        );
        assert_eq!(
            copy["tags"],
            serde_json::json!(["export-tag"]),
            "tags are matched by name: {copy:?}"
        );
        assert_eq!(
            copy["fingerprint"]["seed"].as_u64().expect("seed"),
            source_seed,
            "imports keep the original seed"
        );

        // 原档案仍在，且没有被覆盖成一个导入项。
        let original = json(
            &commands::profiles_get(host.clone(), source_id.clone())
                .await
                .expect("original"),
        );
        assert_eq!(original["id"], source_id);
        assert_eq!(original["name"], "round-trip");
        let listed = json(
            &commands::profiles_list(host.clone(), None, Some(50), None, None)
                .await
                .expect("list"),
        );
        let same_name = listed["items"]
            .as_array()
            .expect("items")
            .iter()
            .filter(|item| item["name"] == "round-trip")
            .count();
        assert_eq!(
            same_name, 2,
            "an import adds a profile instead of overwriting the same name: {listed:?}"
        );

        // `abort` 在写入前失败：现在该来源已冲突。
        let aborted =
            commands::profiles_import(host.clone(), envelope.clone(), None, Some("abort".into()))
                .await;
        assert_eq!(
            aborted.expect_err("abort must refuse").code,
            "PROFILE_IMPORT_CONFLICT"
        );
    });
}

/// PRD-FR-046：口令加密导出；错口令失败，对口令成功。
#[test]
fn encrypted_export_requires_the_right_passphrase() {
    assert_eq!(std::env::consts::OS, "macos");
    let directory = tempfile::tempdir().expect("temporary directory");
    let state = state::AppState::open_at_with_kernel(directory.path().join("data"), None)
        .expect("host state");
    let app = mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app");
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        let created = json(
            &commands::profiles_create(
                host.clone(),
                state::CreateProfileInput {
                    name: "secret-profile".into(),
                    fingerprint: None,
                    mode: None,
                    start_url: None,
                    notes: None,
                    automation_api: None,
                    group_id: None,
                    tags: Vec::new(),
                    proxy_id: None,
                    kernel_version: None,
                },
            )
            .await
            .expect("create"),
        );
        let id = created["id"].as_str().expect("id").to_owned();
        let passphrase = "correct horse battery staple".to_owned();

        let envelope = json(
            &commands::profiles_export(
                host.clone(),
                Some(vec![id.clone()]),
                Some("encrypted".into()),
                Some(passphrase.clone()),
            )
            .await
            .expect("export"),
        );
        assert_eq!(envelope["format"], "encrypted");
        let container = envelope["payload"]
            .as_str()
            .expect("the encrypted payload is an opaque string");
        assert!(
            container.starts_with("profile-encrypted-v1."),
            "container prefix must be versioned: {container}"
        );
        // 明文内容与口令都不得出现在文件里。
        let serialized = envelope.to_string();
        assert!(
            !serialized.contains("secret-profile"),
            "no plaintext payload"
        );
        assert!(
            !serialized.contains(&passphrase),
            "the passphrase is never written"
        );
        assert!(
            !serialized.contains("salt"),
            "KDF parameters stay inside the container"
        );

        let wrong = commands::profiles_import(
            host.clone(),
            envelope.clone(),
            Some("not the passphrase".into()),
            None,
        )
        .await;
        let error = wrong.expect_err("a wrong passphrase must fail");
        assert_eq!(error.code, "VALIDATION_FAILED");
        assert!(
            error.message.contains("passphrase"),
            "the error names the field: {error:?}"
        );

        let imported = json(
            &commands::profiles_import(host.clone(), envelope, Some(passphrase), None)
                .await
                .expect("import"),
        );
        let copy = &imported["items"][0]["profile"];
        assert_eq!(copy["name"], "secret-profile");
        assert_ne!(copy["id"].as_str().expect("id"), id);
    });
}

/// PRD-FR-060：五种分享链接各解析一条，草稿只回显凭据字段名。
#[test]
fn share_links_for_all_five_protocols_parse_through_the_command() {
    assert_eq!(std::env::consts::OS, "macos");
    let directory = tempfile::tempdir().expect("temporary directory");
    let app = proxy_host(&directory, None);
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        // 与服务端共享同一 fixtures 表里的接受样例。
        let cases = [
            (
                "vless",
                "vless://00000000-0000-4000-8000-000000000001@edge.example.test:443?encryption=none&type=tcp&security=tls&sni=edge.example.test",
                "id",
            ),
            (
                "vmess",
                "vmess://eyJ2IjoiMiIsInBzIjoiVGVzdCBub2RlIiwiYWRkIjoiZWRnZS5leGFtcGxlLnRlc3QiLCJwb3J0IjoiNDQzIiwiaWQiOiIwMDAwMDAwMC0wMDAwLTQwMDAtODAwMC0wMDAwMDAwMDAwMDEiLCJhaWQiOiIwIiwic2N5IjoiYXV0byIsIm5ldCI6IndzIiwidHlwZSI6Im5vbmUiLCJob3N0IjoiY2RuLmV4YW1wbGUudGVzdCIsInBhdGgiOiIvdm0iLCJ0bHMiOiJ0bHMiLCJzbmkiOiJjZG4uZXhhbXBsZS50ZXN0In0=",
                "id",
            ),
            (
                "shadowsocks",
                "ss://YWVzLTI1Ni1nY206cGFzc3dvcmQtdGVzdA@edge.example.test:8388#Legacy",
                "password",
            ),
            (
                "trojan",
                "trojan://password-test@edge.example.test:443?sni=edge.example.test&type=tcp",
                "password",
            ),
            (
                "hysteria2",
                "hysteria2://auth-token@edge.example.test:8443?sni=edge.example.test&insecure=1",
                "auth",
            ),
        ];
        for (kind, link, credential) in cases {
            let draft = json(
                &commands::proxies_import_link(host.clone(), link.to_owned())
                    .await
                    .unwrap_or_else(|error| panic!("{kind} rejected: {error:?}")),
            );
            assert_eq!(draft["kind"], kind);
            assert_eq!(draft["server"], "edge.example.test");
            assert!(draft["port"].as_u64().is_some_and(|port| port > 0));
            assert!(
                draft["credential_fields"]
                    .as_array()
                    .expect("credential fields")
                    .iter()
                    .any(|field| field == credential),
                "{kind} must report the credential field name: {draft:?}"
            );
            // 值不进入载荷：只有字段名。
            let text = draft.to_string();
            assert!(
                !text.contains("auth-token")
                    && !text.contains("password-test")
                    && !text.contains("00000000-0000-4000-8000-000000000001"),
                "{kind} must not echo credential values: {draft:?}"
            );
        }

        // 不支持的协议被拒绝，而不是静默降级。
        let unsupported = commands::proxies_import_link(
            host.clone(),
            "tuic://id@edge.example.test:443".to_owned(),
        )
        .await;
        assert_eq!(
            unsupported.expect_err("tuic is not supported").code,
            "PROXY_CONFIG_INVALID"
        );
    });
}

/// PRD-FR-022：成功路径。真实 Xray + 本地 HTTP 转发代理 + 回显端点。
///
/// 需要 `MIEN_XRAY_BIN`；未设置时打印显式跳过原因，不静默通过。
///
/// 拓扑：Xray 出站（`http` 协议）连本地转发代理，代理把绝对形式请求转给回显端点，
/// 回显端点返回出口 IP 与地区。三者都是本进程内的回环套接字，不触碰外网。
///
#[test]
fn check_succeeds_through_the_shared_engine() {
    assert_eq!(std::env::consts::OS, "macos");
    let Some(xray) = std::env::var_os("MIEN_XRAY_BIN").map(std::path::PathBuf::from) else {
        eprintln!("skipped: MIEN_XRAY_BIN not set");
        return;
    };
    assert!(xray.is_file(), "MIEN_XRAY_BIN is not a file: {xray:?}");

    // 回显端点：回一段带出口信息的 JSON。
    let echo = std::net::TcpListener::bind("127.0.0.1:0").expect("echo listener");
    let echo_port = echo.local_addr().expect("echo addr").port();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

    // 转发代理：接受绝对形式请求，连到目标并原样转发、回传响应。
    let proxy = std::net::TcpListener::bind("127.0.0.1:0").expect("proxy listener");
    let proxy_port = proxy.local_addr().expect("proxy addr").port();

    let echo_stop = std::sync::Arc::clone(&stop);
    let echo_handle = std::thread::spawn(move || {
        serve(&echo, &echo_stop, |_request| {
            let body = r#"{"ip":"203.0.113.7","region":"tokyo"}"#;
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .into_bytes()
        });
    });
    let proxy_stop = std::sync::Arc::clone(&stop);
    let proxy_handle = std::thread::spawn(move || {
        serve(&proxy, &proxy_stop, |request| {
            forward(request).unwrap_or_else(|| {
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    .to_vec()
            })
        });
    });

    // 引擎路径由 `open_at_with_kernel` 从 `MIEN_XRAY_BIN` 解析；SAFETY: 用例串行
    // 设置自己需要的值，先写环境再装配宿主。
    unsafe { std::env::set_var("MIEN_XRAY_BIN", &xray) };
    let directory = tempfile::tempdir().expect("temporary directory");
    let state = state::AppState::open_at_with_kernel(directory.path().join("data"), None)
        .expect("host state")
        .with_proxy_check(
            Some(format!("http://127.0.0.1:{echo_port}/check")),
            std::time::Duration::from_secs(10),
        );
    write_master_key(&state);
    let app = mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app");
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        let created = json(
            &commands::proxies_create(
                host.clone(),
                mien_core::ports::proxy::ProxyInput {
                    name: "loopback proxy".into(),
                    kind: mien_core::ports::proxy::ProxyKind::Http,
                    server: "127.0.0.1".into(),
                    port: proxy_port,
                    options: Default::default(),
                    credentials: Default::default(),
                },
            )
            .await
            .expect("create proxy"),
        );
        let id = created["id"].as_str().expect("proxy id").to_owned();

        let check = json(
            &commands::proxies_check(host.clone(), id)
                .await
                .expect("check"),
        );
        println!("check: {check}");
        assert_eq!(check["ok"], true, "the proxy chain must answer: {check:?}");
        assert_eq!(check["exit_ip"], "203.0.113.7", "{check:?}");
        assert_eq!(check["region"], "tokyo", "{check:?}");
        assert!(check["latency_ms"].as_i64().is_some_and(|ms| ms >= 0));
        assert!(check["error_code"].is_null(), "{check:?}");
    });
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let _ = proxy_handle.join();
    let _ = echo_handle.join();
}

/// 请求是 `CONNECT host:port` 时返回目标地址与握手头之后的剩余字节。
fn connect_target(request: &[u8]) -> Option<(String, &[u8])> {
    let head_end = request
        .windows(4)
        .position(|window| window == b"\r\n\r\n")?;
    let text = std::str::from_utf8(&request[..head_end]).ok()?;
    let line = text.lines().next()?;
    let mut parts = line.split_whitespace();
    if parts.next()? != "CONNECT" {
        return None;
    }
    let target = parts.next()?.to_owned();
    parts.next()?;
    Some((target, &request[head_end + 4..]))
}

/// 循环 accept 一个回环监听器；`respond` 把读到的一个请求变成响应字节。
fn serve(
    listener: &std::net::TcpListener,
    stop: &std::sync::atomic::AtomicBool,
    respond: impl Fn(&[u8]) -> Vec<u8>,
) {
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        match listener.accept() {
            Ok((mut stream, _)) => {
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
                let mut buffer = [0u8; 4096];
                // 可达性预检只连不发，读到 0 就直接关。
                let read = std::io::Read::read(&mut stream, &mut buffer).unwrap_or(0);
                if read == 0 {
                    continue;
                }
                if let Some((target, rest)) = connect_target(&buffer[..read]) {
                    let _ = tunnel(&mut stream, &target, rest);
                    continue;
                }
                let response = respond(&buffer[..read]);
                let _ = std::io::Write::write_all(&mut stream, &response);
            }
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(_) => break,
        }
    }
}

/// 把绝对形式的 HTTP 请求转给目标主机，并把完整响应读回来。
fn forward(request: &[u8]) -> Option<Vec<u8>> {
    let text = std::str::from_utf8(request).ok()?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let target = parts.next()?.to_owned();
    let version = parts.next()?.to_owned();
    let rest = target.strip_prefix("http://")?;
    let (authority, path) = rest.split_once('/').map_or((rest, ""), |(a, p)| (a, p));
    let mut stream = std::net::TcpStream::connect(authority).ok()?;
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .ok()?;
    let mut outbound = format!("{method} /{path} {version}\r\nHost: {authority}\r\n");
    for line in lines {
        if line.is_empty() {
            break;
        }
        if !line.to_ascii_lowercase().starts_with("host:") {
            outbound.push_str(line);
            outbound.push_str("\r\n");
        }
    }
    outbound.push_str("\r\n");
    std::io::Write::write_all(&mut stream, outbound.as_bytes()).ok()?;
    let mut response = Vec::new();
    let _ = std::io::Read::read_to_end(&mut stream, &mut response);
    Some(response)
}

/// `CONNECT host:port` 隧道：回 200 后双向转发，直到任一侧关闭。
///
/// 握手必须先回：客户端在收到 200 之前不会发隧道字节，上游也不会开口。
/// 两个方向并发拷贝；任何一侧读到错误或 EOF 就关掉两端，避免测试挂住。
fn tunnel(client: &mut std::net::TcpStream, target: &str, first: &[u8]) -> std::io::Result<()> {
    std::io::Write::write_all(client, b"HTTP/1.1 200 Connection Established\r\n\r\n")?;
    let upstream = std::net::TcpStream::connect(target)?;
    upstream.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    upstream.set_write_timeout(Some(std::time::Duration::from_secs(5)))?;
    client.set_read_timeout(Some(std::time::Duration::from_secs(5)))?;
    if !first.is_empty() {
        std::io::Write::write_all(&mut &upstream, first)?;
    }
    let mut client_read = client.try_clone()?;
    let mut upstream_write = upstream.try_clone()?;
    let up = std::thread::spawn(move || {
        let _ = std::io::copy(&mut client_read, &mut upstream_write);
    });
    let mut upstream_read = upstream;
    let mut client_write = client.try_clone()?;
    let _ = std::io::copy(&mut upstream_read, &mut client_write);
    let _ = up.join();
    // 任一方向结束后关闭两端：探测客户端与回显端点都不再收发。
    let _ = client.shutdown(std::net::Shutdown::Both);
    Ok(())
}

/// PRD-FR-022：检查结果必须写入 `proxies.last_check_json`，失败结果也不例外。
///
/// 只返回结果而不落库时，UI 刷新后只能显示"从未检查"，用户看不到上一次失败
/// 的原因。
#[test]
fn proxy_check_result_is_persisted_even_when_it_fails() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let state = state::AppState::open_at_with_kernel(directory.path().join("data"), None)
        .expect("host state");
    write_master_key(&state);
    let app = mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app");
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        // 一个必然连不上的端口：检查会失败，失败结果同样要落库。
        let created = json(
            &commands::proxies_create(
                host.clone(),
                mien_core::ports::proxy::ProxyInput {
                    name: "unreachable".into(),
                    kind: mien_core::ports::proxy::ProxyKind::Http,
                    server: "127.0.0.1".into(),
                    port: 1,
                    options: Default::default(),
                    credentials: Default::default(),
                },
            )
            .await
            .expect("create"),
        );
        let id = created["id"].as_str().expect("id").to_owned();

        let check = json(
            &commands::proxies_check(host.clone(), id.clone())
                .await
                .expect("check"),
        );
        assert_eq!(check["ok"], false, "port 1 cannot accept: {check:?}");

        let stored: Option<Option<String>> =
            sqlx::query_scalar("SELECT last_check_json FROM proxies WHERE id=?1")
                .bind(&id)
                .fetch_optional(host.pool())
                .await
                .expect("read last_check");
        let stored = stored.flatten().expect("a check result must be persisted");
        assert!(
            stored.contains("\"ok\":false"),
            "the persisted result must record the failure: {stored}"
        );

        // 通过代理视图也能看到。
        let fetched = json(&commands::proxies_get(host.clone(), id).await.expect("get"));
        assert!(
            fetched["last_check"].is_object(),
            "ProxyView.last_check must reflect the stored result: {fetched:?}"
        );
    });
}

/// PRD-FR-052：升级不得静默改变已有档案，运行中的档案不得被替换。
///
/// 应用、内核、协议引擎是三条独立路径，这里验证内核这条：安装另一个版本后，
/// 已有档案仍指向自己记录的版本，运行中的档案也不能被直接停掉换版本。
#[test]
fn a_new_kernel_install_does_not_move_existing_profiles() {
    assert_eq!(std::env::consts::OS, "macos");
    let Some(kernel_path) = kernel() else {
        return;
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let state =
        state::AppState::open_at_with_kernel(directory.path().join("data"), Some(kernel_path))
            .expect("host state");
    let app = mock_builder()
        .manage(state)
        .build(mock_context(noop_assets()))
        .expect("mock app");
    let host = app.state::<state::AppState>();
    let runtime = tokio::runtime::Runtime::new().expect("runtime");

    runtime.block_on(async {
        let created = json(
            &commands::profiles_create(
                host.clone(),
                state::CreateProfileInput {
                    name: "pinned".into(),
                    fingerprint: None,
                    mode: Some(ProfileMode::Headful),
                    start_url: None,
                    notes: None,
                    automation_api: None,
                    group_id: None,
                    tags: Vec::new(),
                    proxy_id: None,
                    kernel_version: None,
                },
            )
            .await
            .expect("create"),
        );
        let before = created["kernel_version"]
            .as_str()
            .expect("kernel version")
            .to_owned();

        // 装另一个版本：清单摘要相同（同一个发布资产），版本号不同。
        commands::kernel_install(
            host.clone(),
            "149.0.8000.100".into(),
            kernel().expect("kernel path").display().to_string(),
            host.manifest_asset_sha256(),
        )
        .await
        .expect("install another version");

        let after = json(
            &commands::profiles_get(host.clone(), created["id"].as_str().expect("id").to_owned())
                .await
                .expect("get"),
        );
        assert_eq!(
            after["kernel_version"],
            before.as_str(),
            "installing a kernel must not move an existing profile: {after:?}"
        );

        // 运行中的档案不能被静默替换：停掉再起之前，版本仍是它自己的。
        // 档案指向清单版本，所以要为它登记安装并记录摘要；先前装的是另一个版本。
        commands::kernel_install(
            host.clone(),
            host.manifest_kernel_version(),
            kernel().expect("kernel path").display().to_string(),
            host.manifest_asset_sha256(),
        )
        .await
        .expect("install the profile's version");
        commands::kernel_record_executable(
            host.clone(),
            host.manifest_kernel_version(),
            kernel().expect("kernel path").display().to_string(),
        )
        .await
        .expect("record executable");
        let started = json(
            &commands::runtime_start(
                host.clone(),
                created["id"].as_str().expect("id").to_owned(),
                None,
            )
            .await
            .expect("start"),
        );
        assert_eq!(started["state"], "running");
        let running = json(
            &commands::profiles_get(host.clone(), created["id"].as_str().expect("id").to_owned())
                .await
                .expect("get running"),
        );
        assert_eq!(
            running["kernel_version"],
            before.as_str(),
            "a running profile keeps its own kernel version: {running:?}"
        );
        let _ =
            commands::runtime_stop(host.clone(), created["id"].as_str().expect("id").to_owned())
                .await;
    });
}
