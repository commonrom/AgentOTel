//! A single-owner segment for host-defined filenames, retention and schemas.
//! Only for regular files opened exclusively by this writer. Each append is
//! one record or batch; a failed write rolls back its incomplete tail.
use std::{
    fs::File,
    io::{self, Seek, Write},
    path::{Path, PathBuf},
};

pub struct Segment {
    destination: PathBuf,
    file: File,
    committed: u64,
}

impl Segment {
    /// Adopt an already opened file so the host can enforce its own directory,
    /// permission and inter-process locking policy before handing it over.
    pub fn new(path: PathBuf, mut file: File) -> io::Result<Self> {
        if !file.metadata()?.is_file() {
            return Err(io::Error::other("log destination is not a file"));
        }
        let committed = file.seek(io::SeekFrom::End(0))?;
        Ok(Self {
            destination: path,
            file,
            committed,
        })
    }
    pub fn path(&self) -> &Path {
        &self.destination
    }
    pub fn fits(&self, size: usize, limit: u64) -> bool {
        self.committed
            .checked_add(size as u64)
            .is_some_and(|next| next <= limit)
    }
    pub fn append(&mut self, payload: &[u8]) -> io::Result<()> {
        let end = self
            .committed
            .checked_add(payload.len() as u64)
            .ok_or_else(|| io::Error::other("segment size overflow"))?;
        if let Err(failure) = self.file.write_all(payload) {
            self.file.set_len(self.committed)?;
            self.file.seek(io::SeekFrom::Start(self.committed))?;
            return Err(failure);
        }
        self.committed = end;
        Ok(())
    }
    /// Rotate before, never inside, a record. On failure to open the next file,
    /// the current segment is retained and the error is surfaced to the caller.
    pub fn append_rotating(
        &mut self,
        payload: &[u8],
        limit: u64,
        open: impl FnOnce() -> io::Result<(PathBuf, File)>,
        rotated: impl FnOnce(&Path),
    ) -> io::Result<()> {
        if payload.len() as u64 > limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized log record",
            ));
        }
        if !self.fits(payload.len(), limit) {
            let (path, file) = open()?;
            let next = Self::new(path, file)?;
            if !next.fits(payload.len(), limit) {
                return Err(io::Error::other("rotation requires space"));
            }
            *self = next;
            rotated(self.path());
        }
        self.append(payload)
    }
    pub fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
