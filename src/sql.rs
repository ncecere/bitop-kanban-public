//! One way to talk to the database, whether it is a SQLite file or a Postgres server.
//!
//! [`Store`](crate::store::Store) writes each query once, in the SQL the two share, with
//! `?1`-style parameters. This module runs it on whichever database is configured and
//! hands back plain values. The few places where the two differ in spelling are
//! rewritten for Postgres in [`for_postgres`].

use std::{
    cell::RefCell,
    collections::HashMap,
    fmt,
    ops::Deref,
    sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel},
    thread,
    time::Duration,
};

use postgres::types::{IsNull, ToSql, Type, private::BytesMut, to_sql_checked};

/// A value going into or coming out of a query.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

#[derive(Debug)]
pub enum Error {
    /// A query that must find a row found none.
    QueryReturnedNoRows,
    Sqlite(rusqlite::Error),
    Postgres(postgres::Error),
    /// A value was not of the kind the code asked for.
    Type(String),
    /// The database could not be reached.
    Unreachable(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::QueryReturnedNoRows => write!(f, "the query returned no rows"),
            Self::Sqlite(error) => write!(f, "{error}"),
            Self::Postgres(error) => match error.as_db_error() {
                Some(db) => write!(f, "{}: {}", db.severity(), db.message()),
                None => write!(f, "{error}"),
            },
            Self::Type(message) | Self::Unreachable(message) => write!(f, "{message}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        match error {
            rusqlite::Error::QueryReturnedNoRows => Self::QueryReturnedNoRows,
            other => Self::Sqlite(other),
        }
    }
}

impl From<postgres::Error> for Error {
    fn from(error: postgres::Error) -> Self {
        Self::Postgres(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

// ----- Values in ----------------------------------------------------------------------

pub trait ToValue {
    fn to_value(&self) -> Value;
}

impl ToValue for Value {
    fn to_value(&self) -> Value {
        self.clone()
    }
}

impl ToValue for i64 {
    fn to_value(&self) -> Value {
        Value::Int(*self)
    }
}

impl ToValue for i32 {
    fn to_value(&self) -> Value {
        Value::Int(i64::from(*self))
    }
}

impl ToValue for u8 {
    fn to_value(&self) -> Value {
        Value::Int(i64::from(*self))
    }
}

impl ToValue for usize {
    fn to_value(&self) -> Value {
        Value::Int(*self as i64)
    }
}

impl ToValue for bool {
    fn to_value(&self) -> Value {
        Value::Int(i64::from(*self))
    }
}

impl ToValue for f64 {
    fn to_value(&self) -> Value {
        Value::Real(*self)
    }
}

impl ToValue for str {
    fn to_value(&self) -> Value {
        Value::Text(self.to_owned())
    }
}

impl ToValue for String {
    fn to_value(&self) -> Value {
        Value::Text(self.clone())
    }
}

impl ToValue for [u8] {
    fn to_value(&self) -> Value {
        Value::Blob(self.to_vec())
    }
}

impl ToValue for Vec<u8> {
    fn to_value(&self) -> Value {
        Value::Blob(self.clone())
    }
}

impl<T: ToValue + ?Sized> ToValue for &T {
    fn to_value(&self) -> Value {
        (**self).to_value()
    }
}

impl<T: ToValue> ToValue for Option<T> {
    fn to_value(&self) -> Value {
        self.as_ref().map_or(Value::Null, ToValue::to_value)
    }
}

/// The parameters of one query, in order.
pub trait Params {
    fn values(self) -> Vec<Value>;
}

impl Params for &[&dyn ToValue] {
    fn values(self) -> Vec<Value> {
        self.iter().map(|value| value.to_value()).collect()
    }
}

impl Params for [&dyn ToValue; 0] {
    fn values(self) -> Vec<Value> {
        Vec::new()
    }
}

macro_rules! array_params {
    ($($count:literal)+) => {$(
        impl<T: ToValue> Params for [T; $count] {
            fn values(self) -> Vec<Value> {
                self.iter().map(ToValue::to_value).collect()
            }
        }
    )+};
}
array_params!(1 2 3 4 5 6 7 8);

/// Parameters from a list whose length is only known when the query runs.
pub struct FromIter(Vec<Value>);

pub fn params_from_iter<I>(values: I) -> FromIter
where
    I: IntoIterator,
    I::Item: ToValue,
{
    FromIter(values.into_iter().map(|value| value.to_value()).collect())
}

impl Params for FromIter {
    fn values(self) -> Vec<Value> {
        self.0
    }
}

/// Parameters of different kinds, written like `params![id, name]`.
macro_rules! params {
    () => {
        &[] as &[&dyn $crate::sql::ToValue]
    };
    ($($value:expr),+ $(,)?) => {
        &[$(&$value as &dyn $crate::sql::ToValue),+] as &[&dyn $crate::sql::ToValue]
    };
}
pub(crate) use params;

// ----- Values out ---------------------------------------------------------------------

pub trait FromValue: Sized {
    fn from_value(value: &Value) -> Result<Self>;
}

fn wrong<T>(wanted: &str, value: &Value) -> Result<T> {
    let found = match value {
        Value::Null => "nothing",
        Value::Int(_) => "a whole number",
        Value::Real(_) => "a number",
        Value::Text(_) => "text",
        Value::Blob(_) => "bytes",
    };
    Err(Error::Type(format!("the database returned {found} where {wanted} was expected")))
}

impl FromValue for Value {
    fn from_value(value: &Value) -> Result<Self> {
        Ok(value.clone())
    }
}

impl FromValue for i64 {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Int(number) => Ok(*number),
            other => wrong("a whole number", other),
        }
    }
}

impl FromValue for bool {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Int(number) => Ok(*number != 0),
            other => wrong("yes or no", other),
        }
    }
}

impl FromValue for f64 {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Real(number) => Ok(*number),
            Value::Int(number) => Ok(*number as f64),
            other => wrong("a number", other),
        }
    }
}

impl FromValue for String {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Text(text) => Ok(text.clone()),
            other => wrong("text", other),
        }
    }
}

impl FromValue for Vec<u8> {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Blob(bytes) => Ok(bytes.clone()),
            other => wrong("bytes", other),
        }
    }
}

impl<T: FromValue> FromValue for Option<T> {
    fn from_value(value: &Value) -> Result<Self> {
        match value {
            Value::Null => Ok(None),
            other => T::from_value(other).map(Some),
        }
    }
}

/// A column of a row, by its place. Only places are used, as a number.
pub trait RowIndex {
    fn index(self) -> usize;
}

impl RowIndex for usize {
    fn index(self) -> usize {
        self
    }
}

/// One row of a result.
pub struct Row<'a> {
    values: &'a [Value],
}

impl Row<'_> {
    pub fn get<I: RowIndex, T: FromValue>(&self, index: I) -> Result<T> {
        let index = index.index();
        match self.values.get(index) {
            Some(value) => T::from_value(value),
            None => Err(Error::Type(format!("the query has no column {index}"))),
        }
    }
}

/// Turns "no row" into `None`.
pub trait OptionalExtension<T> {
    fn optional(self) -> Result<Option<T>>;
}

impl<T> OptionalExtension<T> for Result<T> {
    fn optional(self) -> Result<Option<T>> {
        match self {
            Ok(value) => Ok(Some(value)),
            Err(Error::QueryReturnedNoRows) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

// ----- The connection -----------------------------------------------------------------

/// What a statement did: the rows it returned, or how many it changed.
struct Outcome {
    rows: Vec<Vec<Value>>,
    changed: usize,
}

enum Request {
    /// One statement with parameters. `rows` says whether its rows are wanted.
    Run { sql: String, params: Vec<Value>, rows: bool },
    /// Statements without parameters, such as `BEGIN` or a schema.
    Batch(String),
    /// The id the last insert was given.
    LastId,
}

enum Backend {
    Sqlite(rusqlite::Connection),
    /// Postgres is driven from a thread of its own, since its client blocks and must not
    /// run on the threads that serve pages.
    Postgres(Sender<(Request, SyncSender<Result<Outcome>>)>),
}

/// The open database. It runs one statement at a time.
pub struct Connection {
    backend: RefCell<Backend>,
}

impl Connection {
    pub fn sqlite(conn: rusqlite::Connection) -> Self {
        Self { backend: RefCell::new(Backend::Sqlite(conn)) }
    }

    /// Connects to a Postgres server by its address, like
    /// `postgres://user:password@host:5432/database`. `schema`, when given, is created
    /// and used in place of `public`, which keeps tests apart.
    pub fn postgres(url: &str, schema: Option<&str>) -> Result<Self> {
        let mut worker = PostgresWorker { url: url.to_owned(), schema: schema.map(str::to_owned), client: None, prepared: HashMap::new(), in_transaction: false };
        let (sender, jobs) = channel();
        let (ready, connected) = sync_channel(1);
        thread::Builder::new()
            .name("postgres".to_owned())
            .spawn(move || {
                // Fail now, not on the first query, when the address is wrong.
                let first = worker.connect().map(|_| ());
                let usable = first.is_ok();
                let _ = ready.send(first);
                if usable {
                    worker.serve(&jobs);
                }
            })
            .map_err(|error| Error::Unreachable(format!("could not start the database thread: {error}")))?;
        connected.recv().map_err(|_| Error::Unreachable("the database thread has stopped".to_owned()))??;
        Ok(Self { backend: RefCell::new(Backend::Postgres(sender)) })
    }

    pub fn is_postgres(&self) -> bool {
        matches!(*self.backend.borrow(), Backend::Postgres(_))
    }

    fn request(&self, request: Request) -> Result<Outcome> {
        match &*self.backend.borrow() {
            Backend::Sqlite(conn) => sqlite_request(conn, request),
            Backend::Postgres(sender) => {
                let (reply, answer) = sync_channel(1);
                sender
                    .send((request, reply))
                    .map_err(|_| Error::Unreachable("the database thread has stopped".to_owned()))?;
                answer.recv().map_err(|_| Error::Unreachable("the database thread has stopped".to_owned()))?
            }
        }
    }

    /// Runs a statement and says how many rows it changed.
    pub fn execute<P: Params>(&self, sql: &str, params: P) -> Result<usize> {
        let outcome = self.request(Request::Run { sql: sql.to_owned(), params: params.values(), rows: false })?;
        Ok(outcome.changed)
    }

    /// Runs a query that returns one row. Without a row it fails with
    /// [`Error::QueryReturnedNoRows`], which [`OptionalExtension::optional`] turns into `None`.
    pub fn query_row<T, P: Params, F: FnOnce(&Row<'_>) -> Result<T>>(&self, sql: &str, params: P, read: F) -> Result<T> {
        let outcome = self.request(Request::Run { sql: sql.to_owned(), params: params.values(), rows: true })?;
        match outcome.rows.first() {
            Some(values) => read(&Row { values }),
            None => Err(Error::QueryReturnedNoRows),
        }
    }

    pub fn prepare(&self, sql: &str) -> Result<Statement<'_>> {
        Ok(Statement { conn: self, sql: sql.to_owned() })
    }

    /// Runs statements that take no parameters.
    pub fn execute_batch(&self, sql: &str) -> Result<()> {
        self.request(Request::Batch(sql.to_owned())).map(|_| ())
    }

    /// The id the last inserted row was given.
    pub fn last_insert_rowid(&self) -> i64 {
        self.request(Request::LastId).map_or(0, |outcome| outcome.changed as i64)
    }

    /// Starts a transaction. It is rolled back unless [`Transaction::commit`] is called.
    pub fn transaction(&mut self) -> Result<Transaction<'_>> {
        self.execute_batch("BEGIN")?;
        Ok(Transaction { conn: self, open: true })
    }
}

/// A query that is run with [`Statement::query_map`].
pub struct Statement<'c> {
    conn: &'c Connection,
    sql: String,
}

impl Statement<'_> {
    /// Runs the query and reads every row.
    pub fn query_map<T, P: Params, F: FnMut(&Row<'_>) -> Result<T>>(
        &mut self,
        params: P,
        mut read: F,
    ) -> Result<std::vec::IntoIter<Result<T>>> {
        let outcome = self.conn.request(Request::Run { sql: self.sql.clone(), params: params.values(), rows: true })?;
        let read: Vec<Result<T>> = outcome.rows.iter().map(|values| read(&Row { values })).collect();
        Ok(read.into_iter())
    }
}

pub struct Transaction<'c> {
    conn: &'c Connection,
    open: bool,
}

impl Transaction<'_> {
    pub fn commit(mut self) -> Result<()> {
        self.open = false;
        self.conn.execute_batch("COMMIT")
    }
}

impl Deref for Transaction<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.conn
    }
}

impl Drop for Transaction<'_> {
    fn drop(&mut self) {
        if self.open {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

// ----- SQLite -------------------------------------------------------------------------

fn sqlite_request(conn: &rusqlite::Connection, request: Request) -> Result<Outcome> {
    match request {
        Request::Batch(sql) => {
            conn.execute_batch(&sql)?;
            Ok(Outcome { rows: Vec::new(), changed: 0 })
        }
        Request::LastId => Ok(Outcome { rows: Vec::new(), changed: conn.last_insert_rowid() as usize }),
        Request::Run { sql, params, rows } => {
            let mut statement = conn.prepare_cached(&sql)?;
            let params = rusqlite::params_from_iter(params.into_iter().map(|value| match value {
                Value::Null => rusqlite::types::Value::Null,
                Value::Int(number) => rusqlite::types::Value::Integer(number),
                Value::Real(number) => rusqlite::types::Value::Real(number),
                Value::Text(text) => rusqlite::types::Value::Text(text),
                Value::Blob(bytes) => rusqlite::types::Value::Blob(bytes),
            }));
            if !rows {
                return Ok(Outcome { rows: Vec::new(), changed: statement.execute(params)? });
            }
            let columns = statement.column_count();
            let mut found = statement.query(params)?;
            let mut all = Vec::new();
            while let Some(row) = found.next()? {
                let mut values = Vec::with_capacity(columns);
                for index in 0..columns {
                    values.push(match row.get::<_, rusqlite::types::Value>(index)? {
                        rusqlite::types::Value::Null => Value::Null,
                        rusqlite::types::Value::Integer(number) => Value::Int(number),
                        rusqlite::types::Value::Real(number) => Value::Real(number),
                        rusqlite::types::Value::Text(text) => Value::Text(text),
                        rusqlite::types::Value::Blob(bytes) => Value::Blob(bytes),
                    });
                }
                all.push(values);
            }
            Ok(Outcome { rows: all, changed: 0 })
        }
    }
}

// ----- Postgres -----------------------------------------------------------------------

/// Rewrites a query for Postgres where its spelling differs from SQLite's:
/// `?1` becomes `$1`, `INSERT OR IGNORE` becomes `ON CONFLICT DO NOTHING`, and
/// `group_concat(x)` becomes `string_agg`. Everything else is written so both accept it.
pub fn for_postgres(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 32);
    let mut quoted = false;
    for character in sql.chars() {
        match character {
            '\'' => {
                quoted = !quoted;
                out.push(character);
            }
            '?' if !quoted => out.push('$'),
            other => out.push(other),
        }
    }
    let mut out = out
        .replace("group_concat(label_id)", "string_agg(CAST(label_id AS TEXT), ',')")
        .replace(
            "group_concat(tp.user_id || ':' || coalesce(tp.done_at, 0))",
            "string_agg(tp.user_id || ':' || coalesce(tp.done_at, 0), ',')",
        );
    if let Some(at) = out.find("INSERT OR IGNORE") {
        out.replace_range(at..at + "INSERT OR IGNORE".len(), "INSERT");
        out.push_str(" ON CONFLICT DO NOTHING");
    }
    out
}

impl ToSql for Value {
    /// Writes the value as the type Postgres expects in that place, so a whole number
    /// can fill a `bigint`, a `double precision`, or a `boolean` alike.
    fn to_sql(&self, ty: &Type, out: &mut BytesMut) -> std::result::Result<IsNull, Box<dyn std::error::Error + Sync + Send>> {
        let mismatch = || Err(format!("cannot send {self:?} where Postgres expects {ty}").into());
        match self {
            Self::Null => Ok(IsNull::Yes),
            Self::Int(number) => match *ty {
                Type::INT8 => number.to_sql(ty, out),
                Type::INT4 => i32::try_from(*number)?.to_sql(ty, out),
                Type::INT2 => i16::try_from(*number)?.to_sql(ty, out),
                Type::BOOL => (*number != 0).to_sql(ty, out),
                Type::FLOAT8 => (*number as f64).to_sql(ty, out),
                Type::TEXT | Type::VARCHAR | Type::UNKNOWN => number.to_string().to_sql(&Type::TEXT, out),
                _ => mismatch(),
            },
            Self::Real(number) => match *ty {
                Type::FLOAT8 => number.to_sql(ty, out),
                Type::FLOAT4 => (*number as f32).to_sql(ty, out),
                _ => mismatch(),
            },
            Self::Text(text) => match *ty {
                Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => text.to_sql(&Type::TEXT, out),
                Type::INT8 => text.trim().parse::<i64>()?.to_sql(ty, out),
                _ => mismatch(),
            },
            Self::Blob(bytes) => match *ty {
                Type::BYTEA => bytes.to_sql(ty, out),
                _ => mismatch(),
            },
        }
    }

    fn accepts(_ty: &Type) -> bool {
        true
    }

    to_sql_checked!();
}

fn postgres_value(row: &postgres::Row, index: usize) -> Result<Value> {
    let ty = row.columns()[index].type_().clone();
    Ok(match ty {
        Type::BOOL => row.try_get::<_, Option<bool>>(index)?.map_or(Value::Null, |yes| Value::Int(i64::from(yes))),
        Type::INT8 => row.try_get::<_, Option<i64>>(index)?.map_or(Value::Null, Value::Int),
        Type::INT4 => row.try_get::<_, Option<i32>>(index)?.map_or(Value::Null, |number| Value::Int(i64::from(number))),
        Type::INT2 => row.try_get::<_, Option<i16>>(index)?.map_or(Value::Null, |number| Value::Int(i64::from(number))),
        Type::FLOAT8 => row.try_get::<_, Option<f64>>(index)?.map_or(Value::Null, Value::Real),
        Type::FLOAT4 => row.try_get::<_, Option<f32>>(index)?.map_or(Value::Null, |number| Value::Real(f64::from(number))),
        Type::BYTEA => row.try_get::<_, Option<Vec<u8>>>(index)?.map_or(Value::Null, Value::Blob),
        Type::TEXT | Type::VARCHAR | Type::BPCHAR | Type::NAME | Type::UNKNOWN => {
            row.try_get::<_, Option<String>>(index)?.map_or(Value::Null, Value::Text)
        }
        other => return Err(Error::Type(format!("a column of the Postgres type {other} is not read here; cast it in the query"))),
    })
}

struct PostgresWorker {
    url: String,
    schema: Option<String>,
    client: Option<postgres::Client>,
    /// Statements the server has already planned, by their text.
    prepared: HashMap<String, postgres::Statement>,
    /// Whether a transaction is open. A lost connection takes it along, so what was
    /// asked inside one is not asked again on a new connection.
    in_transaction: bool,
}

impl PostgresWorker {
    fn connect(&mut self) -> Result<&mut postgres::Client> {
        let lost = self.client.as_ref().is_none_or(postgres::Client::is_closed);
        if lost {
            self.prepared.clear();
            let mut config: postgres::Config =
                self.url.parse().map_err(|error| Error::Unreachable(format!("the database address is not valid: {error}")))?;
            config.connect_timeout(Duration::from_secs(10));
            config.application_name("bitop-kanban");
            let mut client = config.connect(postgres::NoTls)?;
            if let Some(schema) = &self.schema {
                client.batch_execute(&format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\"; SET search_path TO \"{schema}\""))?;
            }
            self.client = Some(client);
        }
        Ok(self.client.as_mut().expect("the client was just set"))
    }

    fn serve(mut self, jobs: &Receiver<(Request, SyncSender<Result<Outcome>>)>) {
        while let Ok((request, reply)) = jobs.recv() {
            let mut outcome = self.handle(&request);
            // The server went away, as when it restarts: connect again and ask once more.
            // Inside a transaction the work so far is gone, so the caller is told instead.
            let lost = outcome.is_err() && self.client.as_ref().is_none_or(postgres::Client::is_closed);
            if lost {
                let was_in_transaction = std::mem::take(&mut self.in_transaction);
                self.client = None;
                if !was_in_transaction {
                    outcome = self.handle(&request);
                }
            }
            if outcome.is_ok()
                && let Request::Batch(sql) = &request
            {
                match sql.as_str() {
                    "BEGIN" => self.in_transaction = true,
                    "COMMIT" | "ROLLBACK" => self.in_transaction = false,
                    _ => {}
                }
            }
            let _ = reply.send(outcome);
        }
    }

    fn handle(&mut self, request: &Request) -> Result<Outcome> {
        match request {
            Request::Batch(sql) => {
                self.connect()?.batch_execute(sql)?;
                Ok(Outcome { rows: Vec::new(), changed: 0 })
            }
            Request::LastId => {
                let row = self.connect()?.query_one("SELECT lastval()", &[])?;
                Ok(Outcome { rows: Vec::new(), changed: row.try_get::<_, i64>(0)? as usize })
            }
            Request::Run { sql, params, rows } => {
                self.connect()?;
                let statement = match self.prepared.get(sql) {
                    Some(statement) => statement.clone(),
                    None => {
                        let statement = self.connect()?.prepare(&for_postgres(sql))?;
                        self.prepared.insert(sql.clone(), statement.clone());
                        statement
                    }
                };
                let params: Vec<&(dyn ToSql + Sync)> = params.iter().map(|value| value as &(dyn ToSql + Sync)).collect();
                let client = self.connect()?;
                if !*rows {
                    return Ok(Outcome { rows: Vec::new(), changed: client.execute(&statement, &params)? as usize });
                }
                let mut all = Vec::new();
                for row in client.query(&statement, &params)? {
                    let mut values = Vec::with_capacity(row.len());
                    for index in 0..row.len() {
                        values.push(postgres_value(&row, index)?);
                    }
                    all.push(values);
                }
                Ok(Outcome { rows: all, changed: 0 })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::for_postgres;

    #[test]
    fn queries_are_respelled_for_postgres() {
        assert_eq!(for_postgres("SELECT a FROM t WHERE b = ?1 AND c = '?' AND d = ?2"), "SELECT a FROM t WHERE b = $1 AND c = '?' AND d = $2");
        assert_eq!(
            for_postgres("INSERT OR IGNORE INTO task_labels (task_id, label_id) VALUES (?1, ?2)"),
            "INSERT INTO task_labels (task_id, label_id) VALUES ($1, $2) ON CONFLICT DO NOTHING"
        );
    }
}
