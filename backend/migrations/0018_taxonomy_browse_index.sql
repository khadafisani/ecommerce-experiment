ALTER TABLE taxonomy ADD INDEX IF NOT EXISTS taxonomy_kind_status_name (kind, status, name);
