-- v2: Deep検索（検索モード Research）の回数をプロバイダ固有の検索タイプ名に頼らず数えるための列
ALTER TABLE usage_daily ADD COLUMN research_count INTEGER NOT NULL DEFAULT 0;
ALTER TABLE reservations ADD COLUMN is_research INTEGER NOT NULL DEFAULT 0;
CREATE INDEX usage_daily_day ON usage_daily(day);
CREATE INDEX requests_status_ts ON requests(status, ts);
