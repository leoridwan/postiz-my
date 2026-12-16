//! SQLite `Database` implementation using bundled `rusqlite` with WAL mode and idempotent migrations.

use async_trait::async_trait;
use postiz_core::ports::{AppError, Database, DbRow, DbValue};
use rusqlite::types::{Value as SqlValue, ValueRef};
use rusqlite::{params_from_iter, Connection};
use serde_json::Value as JsonValue;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

const MIGRATIONS: &[(&str, &str)] = &[
    (
        "0001_initial.sql",
        include_str!("../../../migrations/0001_initial.sql"),
    ),
    (
        "0002_media_blobs.sql",
        include_str!("../../../migrations/0002_media_blobs.sql"),
    ),
    (
        "0003_security_hardening.sql",
        include_str!("../../../migrations/0003_security_hardening.sql"),
    ),
];

pub struct SqliteDatabase {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteDatabase {
    pub fn open(db_path: &str) -> Result<Self, AppError> {
        // H-9: Strip `sqlite://`, `sqlite:`, `file:` prefixes AND any `?mode=rwc` query suffix
        let without_scheme = db_path
            .strip_prefix("sqlite://")
            .or_else(|| db_path.strip_prefix("sqlite:"))
            .or_else(|| db_path.strip_prefix("file:"))
            .unwrap_or(db_path);
        let cleaned_path = without_scheme.split('?').next().unwrap_or(without_scheme);

        if cleaned_path != ":memory:" {
            if let Some(parent) = Path::new(cleaned_path).parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent).map_err(|e| {
                        AppError::Database(format!(
                            "Failed to create database directory '{}': {e}",
                            parent.display()
                        ))
                    })?;
                }
            }
        }

        let conn = if cleaned_path == ":memory:" {
            Connection::open_in_memory()
        } else {
            Connection::open(cleaned_path)
        }
        .map_err(|e| {
            AppError::Database(format!("Failed to open SQLite DB '{cleaned_path}': {e}"))
        })?;

        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA busy_timeout = 5000;",
        )
        .map_err(|e| AppError::Database(format!("Failed to configure SQLite PRAGMAs: {e}")))?;

        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        db.run_migrations()?;
        Ok(db)
    }

    fn run_migrations(&self) -> Result<(), AppError> {
        let conn = self
            .conn
            .lock()
            .map_err(|_| AppError::Database("SQLite mutex poisoned".into()))?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS _migrations (
                name TEXT PRIMARY KEY,
                applied_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now'))
            );",
        )
        .map_err(|e| AppError::Database(format!("Failed to ensure _migrations table: {e}")))?;

        for (name, sql) in MIGRATIONS {
            let already_applied: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM _migrations WHERE name = ?1)",
                    [*name],
                    |row| row.get::<_, i64>(0),
                )
                .map(|v| v != 0)
                .map_err(|e| AppError::Database(e.to_string()))?;

            if !already_applied {
                conn.execute_batch(sql)
                    .map_err(|e| AppError::Database(format!("Migration {name} failed: {e}")))?;
                conn.execute("INSERT INTO _migrations (name) VALUES (?1)", [*name])
                    .map_err(|e| AppError::Database(e.to_string()))?;
                tracing::info!("Applied SQLite migration {name}");
            }
        }

        Ok(())
    }
}

fn to_sql_value(v: &DbValue) -> SqlValue {
    match v {
        DbValue::Null => SqlValue::Null,
        DbValue::Int(i) => SqlValue::Integer(*i),
        DbValue::Float(f) => SqlValue::Real(*f),
        DbValue::Text(s) => SqlValue::Text(s.clone()),
        DbValue::Blob(b) => SqlValue::Blob(b.clone()),
    }
}

fn value_ref_to_json(val: ValueRef<'_>) -> JsonValue {
    match val {
        ValueRef::Null => JsonValue::Null,
        ValueRef::Integer(i) => JsonValue::from(i),
        ValueRef::Real(f) => JsonValue::from(f),
        ValueRef::Text(bytes) => JsonValue::String(String::from_utf8_lossy(bytes).into_owned()),
        ValueRef::Blob(bytes) => JsonValue::String(hex::encode(bytes)),
    }
}

#[async_trait]
impl Database for SqliteDatabase {
    async fn query(&self, sql: &str, params: &[DbValue]) -> Result<Vec<DbRow>, AppError> {
        let conn_arc = Arc::clone(&self.conn);
        let sql_owned = sql.to_string();
        let sql_params: Vec<SqlValue> = params.iter().map(to_sql_value).collect();

        tokio::task::spawn_blocking(move || {
            let conn = conn_arc
                .lock()
                .map_err(|_| AppError::Database("SQLite mutex poisoned".into()))?;
            let mut stmt = conn
                .prepare(&sql_owned)
                .map_err(|e| AppError::Database(format!("SQL prepare failed: {e}")))?;
            let col_names: Vec<String> = stmt
                .column_names()
                .into_iter()
                .map(|s| s.to_string())
                .collect();

            let mut rows = stmt
                .query(params_from_iter(sql_params.iter()))
                .map_err(|e| AppError::Database(format!("SQL query failed: {e}")))?;

            let mut out = Vec::new();
            while let Some(row) = rows
                .next()
                .map_err(|e| AppError::Database(format!("SQL row read failed: {e}")))?
            {
                let mut cols = HashMap::with_capacity(col_names.len());
                for (i, name) in col_names.iter().enumerate() {
                    let val = row
                        .get_ref(i)
                        .map_err(|e| AppError::Database(e.to_string()))?;
                    cols.insert(name.clone(), value_ref_to_json(val));
                }
                out.push(DbRow { cols });
            }
            Ok(out)
        })
        .await
        .map_err(|e| AppError::Database(format!("SQLite task join error: {e}")))?
    }

    async fn execute(&self, sql: &str, params: &[DbValue]) -> Result<u64, AppError> {
        let conn_arc = Arc::clone(&self.conn);
        let sql_owned = sql.to_string();
        let sql_params: Vec<SqlValue> = params.iter().map(to_sql_value).collect();

        tokio::task::spawn_blocking(move || {
            let conn = conn_arc
                .lock()
                .map_err(|_| AppError::Database("SQLite mutex poisoned".into()))?;
            let changed = conn
                .execute(&sql_owned, params_from_iter(sql_params.iter()))
                .map_err(|e| {
                    let msg = e.to_string();
                    if msg.contains("UNIQUE constraint failed") {
                        AppError::Conflict(format!("Resource already exists: {msg}"))
                    } else {
                        AppError::Database(format!("SQL execute failed: {msg}"))
                    }
                })?;
            Ok(changed as u64)
        })
        .await
        .map_err(|e| AppError::Database(format!("SQLite task join error: {e}")))?
    }

    async fn execute_batch(&self, statements: &[(String, Vec<DbValue>)]) -> Result<(), AppError> {
        let conn_arc = Arc::clone(&self.conn);
        let owned: Vec<(String, Vec<SqlValue>)> = statements
            .iter()
            .map(|(s, p)| (s.clone(), p.iter().map(to_sql_value).collect()))
            .collect();

        tokio::task::spawn_blocking(move || {
            let mut conn = conn_arc
                .lock()
                .map_err(|_| AppError::Database("SQLite mutex poisoned".into()))?;
            let tx = conn
                .transaction()
                .map_err(|e| AppError::Database(format!("Begin transaction failed: {e}")))?;
            for (sql, params) in owned {
                tx.execute(&sql, params_from_iter(params.iter()))
                    .map_err(|e| AppError::Database(format!("Batch SQL failed: {e}")))?;
            }
            tx.commit()
                .map_err(|e| AppError::Database(format!("Commit failed: {e}")))?;
            Ok(())
        })
        .await
        .map_err(|e| AppError::Database(format!("SQLite task join error: {e}")))?
    }
}
