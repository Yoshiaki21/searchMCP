-- v1: 初期スキーマ（docs/design.md 3章）
-- 金額はマイクロドル（INTEGER）、日時はUTCのRFC3339文字列、day は設定タイムゾーンでの YYYY-MM-DD

CREATE TABLE settings (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);

CREATE TABLE providers (
  id TEXT PRIMARY KEY,
  api_key TEXT,
  bill_unknown_errors INTEGER NOT NULL DEFAULT 1,
  monthly_budget_micros INTEGER,
  config TEXT NOT NULL
);

CREATE TABLE price_items (
  provider_id TEXT NOT NULL REFERENCES providers(id) ON DELETE CASCADE,
  item TEXT NOT NULL,
  per_units INTEGER NOT NULL,
  price_micros INTEGER NOT NULL,
  currency TEXT NOT NULL DEFAULT 'USD',
  included_results INTEGER,
  PRIMARY KEY (provider_id, item)
);

CREATE TABLE clients (
  id INTEGER PRIMARY KEY,
  name TEXT NOT NULL UNIQUE,
  token_hash BLOB NOT NULL UNIQUE,
  token_hint TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  tools TEXT NOT NULL DEFAULT '["web_search","web_search_fresh","web_fetch"]',
  limit_monthly_micros INTEGER,
  limit_daily_micros INTEGER,
  limit_rpm INTEGER DEFAULT 20,
  limit_deep_daily INTEGER DEFAULT 10,
  warn_pct INTEGER DEFAULT 80,
  created_at TEXT NOT NULL,
  last_used_at TEXT
);

CREATE TABLE reservations (
  id INTEGER PRIMARY KEY,
  client_id INTEGER NOT NULL,
  provider_id TEXT NOT NULL,
  search_type TEXT NOT NULL,
  amount_micros INTEGER NOT NULL,
  created_at TEXT NOT NULL
);

CREATE TABLE requests (
  id INTEGER PRIMARY KEY,
  ts TEXT NOT NULL,
  client_id INTEGER REFERENCES clients(id) ON DELETE SET NULL,
  client_name TEXT,
  mcp_client_name TEXT,
  mcp_client_version TEXT,
  provider_id TEXT,
  tool TEXT NOT NULL,
  search_type TEXT,
  reroute TEXT,
  reroute_reason TEXT,
  retry_of INTEGER REFERENCES requests(id) ON DELETE SET NULL,
  query TEXT,
  args_json TEXT NOT NULL,
  status TEXT NOT NULL,
  reason TEXT,
  http_status INTEGER,
  error_tag TEXT,
  estimated_micros INTEGER NOT NULL DEFAULT 0,
  actual_micros INTEGER NOT NULL DEFAULT 0,
  cost_is_estimate INTEGER NOT NULL DEFAULT 0,
  latency_ms INTEGER,
  result_count INTEGER,
  results_json TEXT,
  warnings_json TEXT,
  notices_json TEXT,
  response_body TEXT
);
CREATE INDEX requests_ts ON requests(ts);
CREATE INDEX requests_client_ts ON requests(client_id, ts);

CREATE TABLE usage_daily (
  day TEXT NOT NULL,
  client_id INTEGER NOT NULL,
  provider_id TEXT NOT NULL,
  search_type TEXT NOT NULL,
  request_count INTEGER NOT NULL DEFAULT 0,
  rejected_count INTEGER NOT NULL DEFAULT 0,
  cost_micros INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (day, client_id, provider_id, search_type)
);

CREATE TABLE events (
  id INTEGER PRIMARY KEY,
  first_ts TEXT NOT NULL,
  last_ts TEXT NOT NULL,
  kind TEXT NOT NULL,
  severity TEXT NOT NULL,
  client_id INTEGER,
  message TEXT NOT NULL,
  dedupe_key TEXT,
  count INTEGER NOT NULL DEFAULT 1,
  data_json TEXT
);
CREATE INDEX events_dedupe ON events(dedupe_key, last_ts);
CREATE INDEX events_last_ts ON events(last_ts);

CREATE TABLE sessions (
  id_hash BLOB PRIMARY KEY,
  csrf_token TEXT NOT NULL,
  created_at TEXT NOT NULL,
  expires_at TEXT NOT NULL
);
