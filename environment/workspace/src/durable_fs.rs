// SPDX-License-Identifier: MIT
//! Disk-backed crash-simulating filesystem wrapper with explicit fsync tracking.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use crate::clock::{TICKS_FSYNC, TICKS_IO_PAGE};
use crate::metrics::EngineMetrics;
use crate::{LsmError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileKind {
    Wal,
    Sstable,
    Manifest,
    Temp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultPoint {
    None,
    FailBeforeWalSync,
    FailBeforeSstSync,
    FailBeforeManifestSync,
}

#[derive(Debug, Clone)]
struct FileTrack {
    durable_len: u64,
    current_len: u64,
    kind: FileKind,
}

#[derive(Debug)]
struct FsInner {
    files: BTreeMap<String, FileTrack>,
    fault: FaultPoint,
}

pub struct DurableFs {
    root: PathBuf,
    metrics: Arc<EngineMetrics>,
    os_fsync: bool,
    inner: Mutex<FsInner>,
}

impl DurableFs {
    pub fn open_dir(
        root: impl AsRef<Path>,
        metrics: Arc<EngineMetrics>,
        os_fsync: bool,
    ) -> Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root)?;
        let mut files = BTreeMap::new();
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_file() {
                if let Some(name) = entry.file_name().to_str() {
                    let kind = classify_filename(name);
                    let len = meta.len();
                    files.insert(
                        name.to_string(),
                        FileTrack {
                            durable_len: len,
                            current_len: len,
                            kind,
                        },
                    );
                }
            }
        }
        Ok(Self {
            root,
            metrics,
            os_fsync,
            inner: Mutex::new(FsInner {
                files,
                fault: FaultPoint::None,
            }),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn metrics(&self) -> &Arc<EngineMetrics> {
        &self.metrics
    }
    pub fn exists(&self, rel: &str) -> bool {
        self.root.join(rel).exists()
    }
    pub fn file_len(&self, rel: &str) -> Result<u64> {
        Ok(fs::metadata(self.root.join(rel))?.len())
    }
    pub fn set_fault(&self, fault: FaultPoint) {
        self.lock_inner().fault = fault;
    }

    fn lock_inner(&self) -> MutexGuard<'_, FsInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn charge_io(&self, bytes: usize) {
        let pages = ((bytes as u64).saturating_add(4095) / 4096).max(1);
        self.metrics.clock.advance(pages * TICKS_IO_PAGE);
    }

    pub fn append(&self, rel: &str, kind: FileKind, data: &[u8]) -> Result<u64> {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join(rel))?;
        f.write_all(data)?;
        f.flush()?;
        let len = f.metadata()?.len();
        self.charge_io(data.len());
        if kind == FileKind::Wal {
            self.metrics.record_wal_bytes(data.len() as u64);
        }
        let mut g = self.lock_inner();
        let tr = g.files.entry(rel.to_string()).or_insert(FileTrack {
            durable_len: 0,
            current_len: 0,
            kind,
        });
        tr.current_len = len;
        tr.kind = kind;
        Ok(len)
    }

    pub fn write_new(&self, rel: &str, kind: FileKind, data: &[u8]) -> Result<()> {
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(self.root.join(rel))?;
        f.write_all(data)?;
        f.flush()?;
        self.charge_io(data.len());
        self.lock_inner().files.insert(
            rel.to_string(),
            FileTrack {
                durable_len: 0,
                current_len: data.len() as u64,
                kind,
            },
        );
        Ok(())
    }

    pub fn sync_file(&self, rel: &str, kind: FileKind) -> Result<()> {
        if let Some(tag) = self.consume_fault(kind) {
            return Err(LsmError::FaultInjected(tag));
        }
        let f = OpenOptions::new()
            .read(true)
            .write(true)
            .open(self.root.join(rel))?;
        if self.os_fsync {
            f.sync_data()?;
        }
        let len = f.metadata()?.len();
        self.metrics.clock.advance(TICKS_FSYNC);
        match kind {
            FileKind::Wal => self.metrics.record_wal_fsync(),
            FileKind::Sstable => self.metrics.record_sst_fsync(),
            FileKind::Manifest => self.metrics.record_manifest_fsync(),
            FileKind::Temp => {}
        }
        self.lock_inner().files.insert(
            rel.to_string(),
            FileTrack {
                durable_len: len,
                current_len: len,
                kind,
            },
        );
        Ok(())
    }

    fn consume_fault(&self, kind: FileKind) -> Option<&'static str> {
        let mut g = self.lock_inner();
        let tag = match (g.fault, kind) {
            (FaultPoint::FailBeforeWalSync, FileKind::Wal) => Some("before_wal_sync"),
            (FaultPoint::FailBeforeSstSync, FileKind::Sstable) => Some("before_sst_sync"),
            (FaultPoint::FailBeforeManifestSync, FileKind::Manifest) => {
                Some("before_manifest_sync")
            }
            _ => None,
        };
        if tag.is_some() {
            g.fault = FaultPoint::None;
        }
        tag
    }

    pub fn rename_durable(&self, from: &str, to: &str, kind: FileKind) -> Result<()> {
        fs::rename(self.root.join(from), self.root.join(to))?;
        let mut g = self.lock_inner();
        let meta = g.files.remove(from).unwrap_or(FileTrack {
            durable_len: 0,
            current_len: 0,
            kind,
        });
        g.files.insert(to.to_string(), FileTrack { kind, ..meta });
        Ok(())
    }

    pub fn read_all(&self, rel: &str) -> Result<Vec<u8>> {
        let data = fs::read(self.root.join(rel))?;
        self.charge_io(data.len());
        Ok(data)
    }

    pub fn read_sstable_meta(&self, rel: &str, offset: u64, len: usize) -> Result<Vec<u8>> {
        self.read_exact_range(rel, offset, len)
    }

    pub fn read_sstable_block(&self, rel: &str, offset: u64, len: usize) -> Result<Vec<u8>> {
        self.metrics.record_sstable_block_read();
        self.read_exact_range(rel, offset, len)
    }

    fn read_exact_range(&self, rel: &str, offset: u64, len: usize) -> Result<Vec<u8>> {
        let mut f = File::open(self.root.join(rel))?;
        f.seek(SeekFrom::Start(offset))?;
        let mut buf = vec![0u8; len];
        f.read_exact(&mut buf)?;
        self.charge_io(len);
        Ok(buf)
    }

    pub fn truncate_and_sync(&self, rel: &str, kind: FileKind, new_len: u64) -> Result<()> {
        let f = OpenOptions::new().write(true).open(self.root.join(rel))?;
        f.set_len(new_len)?;
        if self.os_fsync {
            f.sync_data()?;
        }
        self.metrics.clock.advance(TICKS_FSYNC);
        self.lock_inner().files.insert(
            rel.to_string(),
            FileTrack {
                durable_len: new_len,
                current_len: new_len,
                kind,
            },
        );
        Ok(())
    }

    pub fn remove_file(&self, rel: &str) -> Result<()> {
        let p = self.root.join(rel);
        if p.exists() {
            fs::remove_file(p)?;
        }
        self.lock_inner().files.remove(rel);
        Ok(())
    }

    pub fn is_synced(&self, rel: &str) -> bool {
        self.lock_inner()
            .files
            .get(rel)
            .is_some_and(|m| m.current_len > 0 && m.durable_len == m.current_len)
    }

    pub fn list_files(&self) -> Result<Vec<String>> {
        let mut names: Vec<String> = fs::read_dir(&self.root)?
            .filter_map(|e| e.ok())
            .filter(|e| e.metadata().is_ok_and(|m| m.is_file()))
            .filter_map(|e| e.file_name().to_str().map(String::from))
            .collect();
        names.sort();
        Ok(names)
    }

    pub fn simulate_power_loss(&self) -> Result<()> {
        let mut g = self.lock_inner();
        let mut removed = Vec::new();
        for (rel, meta) in g.files.iter_mut() {
            let p = self.root.join(rel);
            if !p.exists() {
                continue;
            }
            if meta.durable_len == 0 && meta.current_len > 0 {
                fs::remove_file(&p)?;
                removed.push(rel.clone());
            } else if meta.durable_len < meta.current_len {
                OpenOptions::new()
                    .write(true)
                    .open(&p)?
                    .set_len(meta.durable_len)?;
                meta.current_len = meta.durable_len;
            }
        }
        for rel in removed {
            g.files.remove(&rel);
        }
        Ok(())
    }

    pub fn corrupt_append_torn_tail(&self, rel: &str, torn: &[u8]) -> Result<()> {
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.root.join(rel))?;
        f.write_all(torn)?;
        f.flush()?;
        let len = f.metadata()?.len();
        let kind = classify_filename(rel);
        self.lock_inner().files.insert(
            rel.to_string(),
            FileTrack {
                durable_len: len,
                current_len: len,
                kind,
            },
        );
        Ok(())
    }
}

fn classify_filename(name: &str) -> FileKind {
    if name.starts_with("wal_") && name.ends_with(".log") {
        FileKind::Wal
    } else if name.starts_with("sst_") && name.ends_with(".sst") {
        FileKind::Sstable
    } else if name.starts_with("MANIFEST") {
        FileKind::Manifest
    } else {
        FileKind::Temp
    }
}
