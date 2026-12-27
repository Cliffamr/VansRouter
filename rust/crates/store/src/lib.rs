//! SQLite layer (port of `src/lib/db`).
//!
//! The Node process and this one open the same file in WAL mode. Node owns the
//! schema migrations; this side refuses a file whose schema version it does not
//! know, so an older binary never writes into a newer database.

pub mod backup;
pub mod combos;
pub mod connections;
pub mod details;
pub mod foreign;
pub mod keys;
pub mod kv;
pub mod models;
pub mod nodes;
pub mod pools;
pub mod pricing;
pub mod settings;
pub mod usage;

use rusqlite::types::{ToSqlOutput, Value as Sql, ValueRef};
use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use vr_core::js::{self, J, Value};

/// Schema this port was written against (`src/lib/db/schema.js`).
pub const SCHEMA_VERSION: i64 = 8;

pub type Error = String;
pub type Result<T> = std::result::Result<T, Error>;

/// Idle read connections kept open; more are opened under load and dropped after use.
const IDLE_READERS: usize = 8;

pub struct Db {
    path: PathBuf,
    readers: Mutex<Vec<Connection>>,
    writer: Mutex<Connection>,
    pub(crate) settings: Mutex<Option<settings::Cached>>,
    pub(crate) pricing: Mutex<Option<pricing::Cached>>,
}

fn message(e: rusqlite::Error) -> Error {
    e.to_string()
}

fn connect(path: &Path) -> Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let c = Connection::open_with_flags(path, flags).map_err(message)?;
    let sync = js::env("SQLITE_SYNCHRONOUS").filter(|s| s.chars().all(|c| c.is_ascii_alphanumeric()));
    c.execute_batch(&format!(
        "PRAGMA busy_timeout = 5000;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = {};
         PRAGMA temp_store = MEMORY;
         PRAGMA mmap_size = 30000000;
         PRAGMA cache_size = -8000;
         PRAGMA foreign_keys = ON;",
        sync.as_deref().unwrap_or("NORMAL")
    ))
    .map_err(message)?;
    c.set_prepared_statement_cache_capacity(64);
    Ok(c)
}

/// Without a native driver Node keeps the database in memory (sql.js) and
/// writes the whole file now and then. Only native drivers switch it to WAL mode.
fn is_shared(path: &Path) -> Result<bool> {
    let mut head = [0u8; 20];
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    std::io::Read::read_exact(&mut file, &mut head).map_err(|e| e.to_string())?;
    Ok(head[18..] == [2, 2])
}

impl Db {
    /// Whether a database is whole (`verifyDatabaseIntegrity(file)`). Only looks at it.
    pub fn check(path: &Path) -> Result<()> {
        let c = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(message)?;
        let said: String = c.query_row("PRAGMA quick_check(1)", [], |row| row.get(0)).map_err(message)?;
        if said == "ok" { Ok(()) } else { Err(said) }
    }

    /// Opens an existing database. Fails while Node has not created or migrated it yet.
    pub fn open(path: &Path) -> Result<Db> {
        if !is_shared(path)? {
            return Err("Node does not write to it directly".into());
        }
        let writer = connect(path)?;
        let db = Db {
            path: path.to_path_buf(),
            readers: Mutex::new(Vec::new()),
            writer: Mutex::new(writer),
            settings: Mutex::new(None),
            pricing: Mutex::new(None),
        };
        let version = db.read(|c| c.meta("schemaVersion"))?.and_then(|v| js::parse_int(&v)).unwrap_or(0.0) as i64;
        if version != SCHEMA_VERSION {
            return Err(format!("schema version {version}, expected {SCHEMA_VERSION}"));
        }
        // Written last by the Node migration, after every missing column was added.
        let synced = db.read(|c| c.meta("backupSchemaVersion"))?.and_then(|v| js::parse_int(&v)).unwrap_or(0.0) as i64;
        if synced < SCHEMA_VERSION {
            return Err("migration still running".into());
        }
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn read<T>(&self, f: impl FnOnce(&Conn) -> Result<T>) -> Result<T> {
        let idle = self.readers.lock().unwrap().pop();
        let conn = match idle {
            Some(c) => c,
            None => connect(&self.path)?,
        };
        let out = f(&Conn(&conn));
        let mut idle = self.readers.lock().unwrap();
        if idle.len() < IDLE_READERS {
            idle.push(conn);
        }
        out
    }

    /// One write transaction. It takes the write lock up front: with two processes on the
    /// file, a transaction that reads first and writes later could fail on a stale snapshot.
    pub fn write<T>(&self, f: impl FnOnce(&Conn) -> Result<T>) -> Result<T> {
        let mut conn = self.writer.lock().unwrap_or_else(|e| e.into_inner());
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate).map_err(message)?;
        let out = f(&Conn(&tx))?;
        tx.commit().map_err(message)?;
        Ok(out)
    }

    /// After changes to everything at once.
    pub(crate) fn forget(&self) {
        *self.settings.lock().unwrap_or_else(|e| e.into_inner()) = None;
        *self.pricing.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    pub fn checkpoint(&self) {
        if let Ok(c) = self.writer.lock() {
            let _ = c.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
        }
    }
}

/// A connection with the calling conventions of the JS adapters: rows are objects,
/// parameters are JSON values.
pub struct Conn<'a>(&'a Connection);

struct Param<'a>(&'a Value);

impl rusqlite::ToSql for Param<'_> {
    fn to_sql(&self) -> rusqlite::Result<ToSqlOutput<'_>> {
        Ok(ToSqlOutput::Owned(match self.0 {
            Value::Null => Sql::Null,
            Value::Bool(b) => Sql::Integer(*b as i64),
            Value::Number(x) => match x.as_i64() {
                Some(i) => Sql::Integer(i),
                None => Sql::Real(x.as_f64().unwrap_or(0.0)),
            },
            // NUL bytes would cut the text short in SQLite's C API.
            Value::String(s) => Sql::Text(js::to_utf8(s).replace('\0', "")),
            other => Sql::Text(js::stringify(other)),
        }))
    }
}

fn column(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null | ValueRef::Blob(_) => Value::Null,
        ValueRef::Integer(i) => i.into(),
        ValueRef::Real(f) => js::n(f),
        ValueRef::Text(t) => String::from_utf8_lossy(t).into_owned().into(),
    }
}

impl Conn<'_> {
    pub fn all(&self, sql: &str, params: &[Value]) -> Result<Vec<Value>> {
        let mut st = self.0.prepare_cached(sql).map_err(message)?;
        let names: Vec<String> = st.column_names().iter().map(|s| s.to_string()).collect();
        let mut rows = st.query(rusqlite::params_from_iter(params.iter().map(Param))).map_err(message)?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(message)? {
            let mut o = js::Obj::with_capacity(names.len());
            for (i, name) in names.iter().enumerate() {
                o.insert(name.clone(), column(row.get_ref(i).map_err(message)?));
            }
            out.push(Value::Object(o));
        }
        Ok(out)
    }

    pub fn get(&self, sql: &str, params: &[Value]) -> Result<Option<Value>> {
        Ok(self.all(sql, params)?.into_iter().next())
    }

    /// Number of changed rows.
    pub fn run(&self, sql: &str, params: &[Value]) -> Result<usize> {
        let mut st = self.0.prepare_cached(sql).map_err(message)?;
        st.execute(rusqlite::params_from_iter(params.iter().map(Param))).map_err(message)
    }

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self.get("SELECT value FROM _meta WHERE key = ?", &[key.into()])?.map(|r| js::to_string(r.g("value"))))
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.run(
            "INSERT INTO _meta(key, value) VALUES(?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            &[key.into(), value.into()],
        )?;
        Ok(())
    }
}

/// `parseJson(str, fallback)`
pub(crate) fn json(v: &Value, fallback: Value) -> Value {
    match v {
        Value::Null => fallback,
        Value::String(s) => js::parse_ok(s).unwrap_or(fallback),
        other => other.clone(),
    }
}

/// `{ ...extra, ...columns }` for the tables that keep most fields in a JSON column.
pub(crate) fn unfold(row: &Value, columns: &[&str]) -> Value {
    let extra = json(row.g("data"), js::empty());
    let mut out = if js::is_obj(&extra) { extra } else { js::spread(&js::empty(), &extra) };
    use vr_core::js::JMut;
    for c in columns {
        let v = row.g(c);
        out.set(c, if *c == "isActive" { (v.as_i64() == Some(1)).into() } else { v.clone() });
    }
    out
}

/// Where the data lives (`src/lib/dataDir.js`).
pub fn data_dir() -> PathBuf {
    let home = || PathBuf::from(js::env("HOME").unwrap_or_else(|| "/".into()));
    let default = || {
        if cfg!(windows) {
            let base = js::env("APPDATA").map(PathBuf::from).unwrap_or_else(|| home().join("AppData").join("Roaming"));
            base.join("9router")
        } else {
            home().join(".9router")
        }
    };
    let Some(configured) = js::env("DATA_DIR").filter(|s| !s.is_empty()) else { return default() };
    let norm = configured.to_lowercase().replace('\\', "/");
    let throwaway = norm.contains("smoke")
        || norm.starts_with("/tmp/9router-data-")
        || (cfg!(target_os = "macos") && norm.contains("/var/folders/"));
    // A build of the app always runs as production.
    let production = js::env("NODE_ENV").is_none_or(|v| v == "production") || js::env("pm_id").is_some();
    if throwaway && js::env("DATA_DIR_ALLOW_TEMP").as_deref() != Some("1") && production {
        return default();
    }
    if cfg!(windows) && configured.starts_with('/') {
        return default();
    }
    match std::fs::create_dir_all(&configured) {
        Ok(()) => PathBuf::from(configured),
        Err(_) => default(),
    }
}

pub fn database_file(data_dir: &Path) -> PathBuf {
    data_dir.join("db").join("data.sqlite")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_a_database_kept_in_memory_alone() {
        let file = std::env::temp_dir().join(format!("vr-store-{}.sqlite", std::process::id()));
        let with = |mode: &str| {
            let c = Connection::open(&file).unwrap();
            c.query_row(&format!("PRAGMA journal_mode = {mode}"), [], |_| Ok(())).unwrap();
            c.execute_batch("CREATE TABLE IF NOT EXISTS _meta (key TEXT PRIMARY KEY, value TEXT)").unwrap();
            c.execute("INSERT OR REPLACE INTO _meta VALUES ('schemaVersion', ?1), ('backupSchemaVersion', ?1)", [SCHEMA_VERSION.to_string()]).unwrap();
        };
        assert!(Db::open(&file).is_err());
        with("DELETE");
        assert!(Db::open(&file).err().unwrap().contains("Node does not write"));
        with("WAL");
        assert!(Db::open(&file).is_ok());
        assert_eq!(Db::check(&file), Ok(()));
        // Overwrites its last page.
        let whole = std::fs::read(&file).unwrap();
        std::fs::write(&file, [&whole[..whole.len() - 4096], &[7; 4096]].concat()).unwrap();
        assert!(Db::check(&file).is_err());
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{end}", file.display()));
        }
    }
}
