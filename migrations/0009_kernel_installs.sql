-- 内核与协议引擎的安装记录；DDL 逐字取自 `docs/DATABASE-SCHEMA.md` 第 2 节。
--
-- 双哈希是这里的要点：`asset_sha256` 是发布资产（DMG/tar）的摘要，
-- `binary_sha256` 是解包后可执行文件的摘要，运行时只比对后者。缺这张表时
-- 启动校验只能拿刚算出的摘要跟它自己比，恒真。
--
-- `active` 加部分唯一索引让同一平台只保留一个生效版本，其余版本并存以便回滚。
CREATE TABLE kernel_installs (
  version TEXT NOT NULL,
  platform TEXT NOT NULL CHECK (platform IN ('macos-arm64','linux-x86_64','windows-x64')),
  path TEXT NOT NULL,
  asset_sha256 TEXT NOT NULL CHECK (length(asset_sha256) = 64 AND asset_sha256 NOT GLOB '*[^0-9a-f]*'),
  binary_sha256 TEXT CHECK (binary_sha256 IS NULL OR (length(binary_sha256) = 64 AND binary_sha256 NOT GLOB '*[^0-9a-f]*')),
  manifest_json TEXT NOT NULL,
  active INTEGER NOT NULL DEFAULT 0 CHECK (active IN (0,1)),
  installed_at TEXT NOT NULL,
  PRIMARY KEY (version, platform)
);

CREATE UNIQUE INDEX idx_kernel_active_per_platform
  ON kernel_installs(platform) WHERE active = 1;

CREATE TABLE proxy_engine_installs (
  engine TEXT NOT NULL CHECK (engine = 'xray-core'),
  version TEXT NOT NULL,
  platform TEXT NOT NULL CHECK (platform IN ('macos-arm64','linux-x86_64','windows-x64')),
  path TEXT NOT NULL,
  asset_sha256 TEXT NOT NULL CHECK (length(asset_sha256) = 64 AND asset_sha256 NOT GLOB '*[^0-9a-f]*'),
  binary_sha256 TEXT CHECK (binary_sha256 IS NULL OR (length(binary_sha256) = 64 AND binary_sha256 NOT GLOB '*[^0-9a-f]*')),
  manifest_json TEXT NOT NULL,
  license TEXT NOT NULL CHECK (license = 'MPL-2.0'),
  source_url TEXT NOT NULL,
  active INTEGER NOT NULL DEFAULT 0 CHECK (active IN (0,1)),
  installed_at TEXT NOT NULL,
  PRIMARY KEY (engine, version, platform)
);

CREATE UNIQUE INDEX idx_engine_active_per_platform
  ON proxy_engine_installs(platform) WHERE active = 1;
