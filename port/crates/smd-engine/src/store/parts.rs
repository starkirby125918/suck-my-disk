//! One transaction contains both the descriptor and every part it names.
//! The empty slot is the disposable index. Daily history uses ISO dates.
use super::{Deserialize, Digest, Serialize, Sha256, msg};
use rusqlite::{Rows, Statement, Transaction, params};
use std::{
    io::{self, Read, Write},
    sync::atomic::{AtomicBool, Ordering},
};

pub(super) const SIZE: usize = 256 * 1024;

#[derive(Serialize, Deserialize)]
pub(super) struct Payload {
    bytes: u64,
    sha256: String,
}

struct Sink<'a, 'db> {
    insert: Statement<'db>,
    key: &'a str,
    slot: &'a str,
    cancel: &'a AtomicBool,
    part: i64,
    bytes: u64,
    hash: Sha256,
    buf: Vec<u8>,
}

impl Sink<'_, '_> {
    fn emit(&mut self) -> io::Result<()> {
        if self.cancel.load(Ordering::Relaxed) {
            // Interrupted would make write_all retry indefinitely.
            return Err(io::Error::other("Cancelled / 已取消"));
        }
        if !self.buf.is_empty() {
            self.insert
                .execute(params![self.key, self.slot, self.part, &self.buf])
                .map_err(io::Error::other)?;
            self.hash.update(&self.buf);
            self.bytes += self.buf.len() as u64;
            self.part += 1;
            self.buf.clear();
        }
        Ok(())
    }
}

impl Write for Sink<'_, '_> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = (SIZE - self.buf.len()).min(data.len());
        self.buf.extend_from_slice(&data[..n]);
        if self.buf.len() == SIZE {
            self.emit()?;
        }
        Ok(n)
    }

    // emit() is only called for full parts and the final remainder.
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn remove(tx: &Transaction<'_>, key: &str, slot: &str) -> Result<(), String> {
    tx.execute(
        "DELETE FROM scan_parts WHERE scope=?1 AND slot=?2",
        [key, slot],
    )
    .map_err(msg)?;
    Ok(())
}

pub(super) fn store(
    tx: &Transaction<'_>,
    key: &str,
    slot: &str,
    cancel: &AtomicBool,
    write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
) -> Result<Payload, String> {
    remove(tx, key, slot)?;
    let mut sink = Sink {
        insert: tx
            .prepare("INSERT INTO scan_parts(scope,slot,part,data) VALUES(?1,?2,?3,?4)")
            .map_err(msg)?,
        key,
        slot,
        cancel,
        part: 0,
        bytes: 0,
        hash: Sha256::new(),
        buf: Vec::with_capacity(SIZE),
    };
    write(&mut sink).map_err(msg)?;
    sink.emit().map_err(msg)?;
    Ok(Payload {
        bytes: sink.bytes,
        sha256: hex::encode(sink.hash.finalize()),
    })
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Incomplete scan data / 扫描数据损坏或不完整",
    )
}

struct Source<'a> {
    rows: Rows<'a>,
    remaining: u64,
    part: i64,
    hash: Sha256,
    buf: Vec<u8>,
    offset: usize,
}

impl Read for Source<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.offset == self.buf.len() {
            if self.remaining == 0 || out.is_empty() {
                return Ok(0);
            }
            let row = self
                .rows
                .next()
                .map_err(io::Error::other)?
                .ok_or_else(invalid)?;
            let number: i64 = row.get(0).map_err(io::Error::other)?;
            let data = row
                .get_ref(1)
                .map_err(io::Error::other)?
                .as_blob()
                .map_err(io::Error::other)?;
            if number != self.part || data.len() as u64 != self.remaining.min(SIZE as u64) {
                return Err(invalid());
            }
            self.buf.clear();
            self.buf.extend_from_slice(data);
            self.offset = 0;
            self.hash.update(data);
            self.remaining -= data.len() as u64;
            self.part += 1;
        }
        let n = (&self.buf[self.offset..]).read(out)?;
        self.offset += n;
        Ok(n)
    }
}

impl Payload {
    pub(super) fn load<T>(
        &self,
        tx: &Transaction<'_>,
        key: &str,
        slot: &str,
        parse: impl FnOnce(&mut dyn Read) -> io::Result<T>,
    ) -> Result<T, String> {
        let mut stmt = tx
            .prepare("SELECT part,data FROM scan_parts WHERE scope=?1 AND slot=?2 ORDER BY part")
            .map_err(msg)?;
        let mut src = Source {
            rows: stmt.query([key, slot]).map_err(msg)?,
            remaining: self.bytes,
            part: 0,
            hash: Sha256::new(),
            buf: Vec::new(),
            offset: 0,
        };
        let value = parse(&mut src).map_err(msg)?;
        if src.remaining != 0
            || src.offset != src.buf.len()
            || src.rows.next().map_err(msg)?.is_some()
            || hex::encode(src.hash.finalize()) != self.sha256
        {
            return Err(msg(invalid()));
        }
        Ok(value)
    }
}
