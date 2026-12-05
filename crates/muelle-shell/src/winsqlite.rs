//! Shared read-only wrapper around Windows' inbox `winsqlite3.dll`.

use std::ffi::{CString, c_char, c_int, c_void};

use windows::{
    Win32::{
        Foundation::HMODULE,
        System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
    },
    core::{PCSTR, w},
};

const SQLITE_OK: c_int = 0;
const SQLITE_ROW: c_int = 100;
const SQLITE_OPEN_READONLY: c_int = 0x01;
const SQLITE_OPEN_URI: c_int = 0x40;
const SQLITE_OPEN_NOMUTEX: c_int = 0x8000;

/// What `GetProcAddress` gives before it is cast to the real C signature.
type Symbol = unsafe extern "system" fn() -> isize;
type OpenV2 =
    unsafe extern "system" fn(*const c_char, *mut *mut c_void, c_int, *const c_char) -> c_int;
type PrepareV2 = unsafe extern "system" fn(
    *mut c_void,
    *const c_char,
    c_int,
    *mut *mut c_void,
    *mut *const c_char,
) -> c_int;
type Step = unsafe extern "system" fn(*mut c_void) -> c_int;
type ColumnInt64 = unsafe extern "system" fn(*mut c_void, c_int) -> i64;
type ColumnBlob = unsafe extern "system" fn(*mut c_void, c_int) -> *const c_void;
type ColumnBytes = unsafe extern "system" fn(*mut c_void, c_int) -> c_int;
type Finalize = unsafe extern "system" fn(*mut c_void) -> c_int;
type Close = unsafe extern "system" fn(*mut c_void) -> c_int;
type BusyTimeout = unsafe extern "system" fn(*mut c_void, c_int) -> c_int;

struct Sqlite {
    open_v2: OpenV2,
    prepare_v2: PrepareV2,
    step: Step,
    column_int64: ColumnInt64,
    column_blob: ColumnBlob,
    column_bytes: ColumnBytes,
    finalize: Finalize,
    close: Close,
    busy_timeout: BusyTimeout,
}

impl Sqlite {
    fn load() -> Option<Self> {
        // SAFETY: Loads a library from System32 only; each symbol is cast to
        // the signature SQLite documents for it.
        unsafe {
            let library: HMODULE =
                LoadLibraryExW(w!("winsqlite3.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32).ok()?;
            let symbol = |name: &[u8]| GetProcAddress(library, PCSTR(name.as_ptr()));
            Some(Self {
                open_v2: std::mem::transmute::<Symbol, OpenV2>(symbol(b"sqlite3_open_v2\0")?),
                prepare_v2: std::mem::transmute::<Symbol, PrepareV2>(symbol(
                    b"sqlite3_prepare_v2\0",
                )?),
                step: std::mem::transmute::<Symbol, Step>(symbol(b"sqlite3_step\0")?),
                column_int64: std::mem::transmute::<Symbol, ColumnInt64>(symbol(
                    b"sqlite3_column_int64\0",
                )?),
                column_blob: std::mem::transmute::<Symbol, ColumnBlob>(symbol(
                    b"sqlite3_column_blob\0",
                )?),
                column_bytes: std::mem::transmute::<Symbol, ColumnBytes>(symbol(
                    b"sqlite3_column_bytes\0",
                )?),
                finalize: std::mem::transmute::<Symbol, Finalize>(symbol(b"sqlite3_finalize\0")?),
                close: std::mem::transmute::<Symbol, Close>(symbol(b"sqlite3_close\0")?),
                busy_timeout: std::mem::transmute::<Symbol, BusyTimeout>(symbol(
                    b"sqlite3_busy_timeout\0",
                )?),
            })
        }
    }
}

/// Read-only connection to a SQLite database via Windows' `winsqlite3.dll`.
pub(crate) struct Database {
    sqlite: Sqlite,
    connection: *mut c_void,
}

impl Database {
    pub(crate) fn open_readonly(path: &str) -> Option<Self> {
        let sqlite = Sqlite::load()?;
        let uri = CString::new(format!("file:{}?mode=ro", path.replace('\\', "/"))).ok()?;
        let mut connection = std::ptr::null_mut();
        // SAFETY: The URI is a valid C string; the connection is closed in Drop.
        let result = unsafe {
            (sqlite.open_v2)(
                uri.as_ptr(),
                &mut connection,
                SQLITE_OPEN_READONLY | SQLITE_OPEN_URI | SQLITE_OPEN_NOMUTEX,
                std::ptr::null(),
            )
        };
        let database = Self { sqlite, connection };
        if result != SQLITE_OK || connection.is_null() {
            return None;
        }
        // SAFETY: A live connection; another service may hold a brief lock.
        unsafe { (database.sqlite.busy_timeout)(database.connection, 200) };
        Some(database)
    }

    pub(crate) fn query(&self, sql: &str, mut row: impl FnMut(&Self, *mut c_void)) -> Option<()> {
        let sql = CString::new(sql).ok()?;
        let mut statement = std::ptr::null_mut();
        // SAFETY: A live connection and a valid statement, finalized below.
        unsafe {
            if (self.sqlite.prepare_v2)(
                self.connection,
                sql.as_ptr(),
                -1,
                &mut statement,
                std::ptr::null_mut(),
            ) != SQLITE_OK
            {
                return None;
            }
            while (self.sqlite.step)(statement) == SQLITE_ROW {
                row(self, statement);
            }
            (self.sqlite.finalize)(statement);
        }
        Some(())
    }

    pub(crate) fn int64(&self, statement: *mut c_void, index: c_int) -> i64 {
        // SAFETY: Column of the current SQLite row.
        unsafe { (self.sqlite.column_int64)(statement, index) }
    }

    pub(crate) fn text(&self, statement: *mut c_void, index: c_int) -> String {
        // SAFETY: The pointer and length come from SQLite for the current row.
        unsafe {
            let data = (self.sqlite.column_blob)(statement, index);
            let len = (self.sqlite.column_bytes)(statement, index);
            if data.is_null() || len <= 0 {
                return String::new();
            }
            String::from_utf8_lossy(std::slice::from_raw_parts(data.cast::<u8>(), len as usize))
                .into_owned()
        }
    }

    pub(crate) fn data_version(&self) -> Option<i64> {
        let mut version = None;
        self.query("PRAGMA data_version", |database, statement| {
            version = Some(database.int64(statement, 0));
        })?;
        version
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        if !self.connection.is_null() {
            // SAFETY: Our own connection, closed once.
            unsafe { (self.sqlite.close)(self.connection) };
        }
    }
}

// SAFETY: The connection is used only by the thread that owns the `Database`.
unsafe impl Send for Database {}
