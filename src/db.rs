use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::str::FromStr;

pub async fn init_pool(db_url: &str) -> anyhow::Result<SqlitePool> {
    let opts = SqliteConnectOptions::from_str(db_url)?
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(5)
        .connect_with(opts)
        .await?;

    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS machines(
            mac TEXT PRIMARY KEY,
            ip TEXT,
            disk TEXT,
            capacity_bytes INTEGER,
            uefi INTEGER DEFAULT 1,
            status TEXT DEFAULT 'idle',
            current_image_version TEXT,
            last_seen TEXT,
            group_name TEXT,
            model TEXT
        )"#,
    )
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS images(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            name TEXT NOT NULL,
            version TEXT NOT NULL,
            parent_id INTEGER,
            base_image_id INTEGER,
            os TEXT DEFAULT 'linux',
            path TEXT NOT NULL,
            manifest_json TEXT,
            sha256 TEXT,
            delta_path TEXT,
            delta_manifest_json TEXT,
            created_at TEXT,
            group_name TEXT,
            UNIQUE(name, version)
        )"#,
    )
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS groups(
            name TEXT PRIMARY KEY,
            match_pattern TEXT DEFAULT '',
            description TEXT,
            created_at TEXT
        )"#,
    )
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS tasks(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            image_id INTEGER NOT NULL,
            mode TEXT DEFAULT 'full',
            status TEXT DEFAULT 'created',
            created_at TEXT,
            started_at TEXT,
            finished_at TEXT
        )"#,
    )
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS task_targets(
            task_id INTEGER NOT NULL,
            mac TEXT NOT NULL,
            status TEXT DEFAULT 'pending',
            mode TEXT DEFAULT 'full',
            stage TEXT,
            progress INTEGER DEFAULT 0,
            error TEXT,
            target_version TEXT,
            updated_at TEXT,
            PRIMARY KEY(task_id, mac)
        )"#,
    )
    .execute(&pool)
    .await?;

    // 兼容旧库：已有 task_targets 表没有 mode 列
    let has_mode: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM pragma_table_info('task_targets') WHERE name = 'mode'",
    )
    .fetch_one(&pool)
    .await?;
    if has_mode == 0 {
        sqlx::query("ALTER TABLE task_targets ADD COLUMN mode TEXT DEFAULT 'full'")
            .execute(&pool)
            .await?;
    }

    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS events(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            mac TEXT,
            task_id INTEGER,
            stage TEXT,
            message TEXT,
            ts TEXT
        )"#,
    )
    .execute(&pool)
    .await?;

    // 兼容旧库：按需补齐型号组与跨 VLAN 相关列
    for (table, column, decl) in [
        ("machines", "group_name", "TEXT"),
        ("machines", "model", "TEXT"),
        ("machines", "subnet", "TEXT"),
        ("images", "group_name", "TEXT"),
        ("tasks", "subnet", "TEXT"),
        ("tasks", "transport", "TEXT DEFAULT 'multicast'"),
        ("tasks", "port_shift", "INTEGER DEFAULT 0"),
    ] {
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM pragma_table_info(?) WHERE name = ?",
        )
        .bind(table)
        .bind(column)
        .fetch_one(&pool)
        .await?;
        if n == 0 {
            let sql = format!("ALTER TABLE {} ADD COLUMN {} {}", table, column, decl);
            sqlx::query(&sql).execute(&pool).await?;
        }
    }

    Ok(pool)
}
