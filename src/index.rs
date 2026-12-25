//! One index on disk: a Tantivy index, its mapping, and a write-ahead log.
//!
//! A write is acknowledged once it is in the log and fsynced. It becomes searchable at the next commit (`?refresh`,
//! or within a second). A commit starts a new log file and records that file's number inside Tantivy's own atomic
//! commit, so on startup exactly the writes after the last commit are replayed.
use crate::analysis::Analyzers;
use crate::error::{EsError, Res};
use crate::mapping::{self, Mapping};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};
use tantivy::indexer::{IndexWriterOptions, LogMergePolicy};
use tantivy::schema::{Field, IndexRecordOption, Schema, Value as _};
use tantivy::index::SegmentId;
use tantivy::{DocSet, IndexReader, IndexWriter, ReloadPolicy, Searcher, SegmentReader, TERMINATED, TantivyDocument, Term};

/// Commit early once this much uncommitted source has built up, to bound memory during big loads.
const MAX_PENDING_BYTES: usize = 24 << 20;
const WRITER_MEMORY: usize = 32 << 20;
/// Close an idle index's writer (threads and buffers) after this long.
const WRITER_IDLE: Duration = Duration::from_secs(20);

pub struct Index {
    pub name: String,
    pub uuid: String,
    dir: PathBuf,
    /// Always replaced before the mapping, so whoever reads the mapping first gets a searcher that has its fields.
    core: RwLock<Arc<Core>>,
    mapping: RwLock<Arc<Mapping>>,
    /// `_close`d: it keeps its records, but they can't be read or changed until `_open`.
    closed: AtomicBool,
    state: Mutex<State>,
    /// How many nested objects have a value in a field, and how many different ones they have together.
    objects: Mutex<HashMap<(SegmentId, String), (u64, u64)>>,
    /// The aliases that it has, for queries on `_index`.
    known_as: RwLock<Vec<String>>,
}

/// The Tantivy index in one of `<index>/data*`. `meta.json` names the current one.
struct Core {
    data: String,
    tantivy: tantivy::Index,
    schema: Schema,
    reader: IndexReader,
}
impl Core {
    fn open(dir: &Path, data: &str, mapping: &Mapping) -> Res<Self> {
        let tantivy = tantivy::Index::open(tantivy::directory::MmapDirectory::open_with_madvice(dir.join(data), memmap2::Advice::Random).map_err(EsError::internal)?)?;
        mapping.register_analyzers(tantivy.tokenizers())?;
        let reader = tantivy.reader_builder().reload_policy(ReloadPolicy::Manual).doc_store_cache_num_blocks(8).try_into()?;
        Ok(Core { data: data.into(), schema: tantivy.schema(), tantivy, reader })
    }
    fn writer(&self) -> Res<IndexWriter<TantivyDocument>> {
        let options = IndexWriterOptions::builder().num_worker_threads(1).num_merge_threads(1).memory_budget_per_thread(WRITER_MEMORY).build();
        let writer = self.tantivy.writer_with_options(options)?;
        let mut policy = LogMergePolicy::default();
        policy.set_del_docs_ratio_before_merge(0.25);
        writer.set_merge_policy(Box::new(policy));
        // Tantivy gives the first operation the number of the last commit. A merge that starts before the next commit then
        // takes it for done in the files that commit deleted from, and a deleted record comes back. So the first one is a
        // deletion that nothing matches: an id is never empty.
        writer.delete_term(Term::from_field_text(self.schema.get_field(mapping::ID)?, ""));
        Ok(writer)
    }
}

struct Pending {
    version: u64,
    seq: u64,
    routing: Option<String>,
    /// `None` when deleted.
    source: Option<Arc<str>>,
}

struct State {
    writer: Option<IndexWriter<TantivyDocument>>,
    wal: Option<BufWriter<File>>,
    generation: u64,
    next_seq: u64,
    pending: HashMap<String, Pending>,
    pending_bytes: usize,
    dirty: bool,
    last_write: Instant,
    /// Set when the log can't be written. Refuses writes until a restart replays what was acknowledged.
    failed: Option<String>,
    deleted: bool,
    /// Reading the log back after a crash. Until that's finished a commit keeps the log and its number, because
    /// another crash has to start over from it.
    replaying: bool,
}

/// One write, as it's in the log.
struct Op<'a> { id: &'a str, version: u64, seq: u64, routing: Option<&'a str>, replaces: bool }

#[derive(Clone, Copy, PartialEq)]
pub enum OpType { Index, Create }

/// What a write needs besides the record.
#[derive(Clone, Copy, Default)]
pub struct How<'a> {
    pub routing: Option<&'a str>,
    /// Only write if the record is still at this number, in this primary term. The term is always 1 here.
    pub if_seq: Option<(u64, u64)>,
    /// Save it as this version, if that's higher than the one there is, or also if it's the same.
    pub version: Option<(u64, bool)>,
}

pub struct Written {
    pub id: String,
    pub version: u64,
    pub seq: u64,
    pub result: &'static str,
}

pub struct Found {
    pub version: u64,
    pub seq: u64,
    pub routing: Option<String>,
    pub source: Value,
}

/// The values of one of a record's keyword columns, in order.
pub fn words(searcher: &Searcher, column: &str, addr: tantivy::DocAddress) -> Res<Vec<String>> {
    let Some(c) = searcher.segment_reader(addr.segment_ord).fast_fields().str(column)? else { return Ok(vec![]) };
    c.ords().values_for_doc(addr.doc_id).map(|o| { let mut s = String::new(); c.ord_to_str(o, &mut s)?; Ok(s) }).collect()
}

fn sync_dir(dir: &Path) -> std::io::Result<()> { File::open(dir)?.sync_all() }

pub fn write_atomically(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    let mut f = File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&tmp, path)?;
    sync_dir(path.parent().unwrap())
}

type Ready<'a> = &'a dyn Fn(&Arc<Index>) -> Res<()>;

impl Index {
    /// `ready` is the last thing that has to work before there is an index.
    pub fn create(root: &Path, name: &str, uuid: &str, mapping: Mapping, ready: Option<Ready>) -> Res<Self> {
        let tmp = Self::prepare(root, name, uuid, &mapping, ready)?;
        fs::rename(&tmp, root.join(name))?;
        sync_dir(root)?;
        Self::open(root, name)
    }
    /// Whether an index like this could be created.
    pub fn try_out(root: &Path, name: &str, mapping: &Mapping, ready: Ready) -> Res<()> { Ok(fs::remove_dir_all(Self::prepare(root, name, "", mapping, Some(ready))?)?) }
    /// Build it beside its final place, so a crash can't leave half an index.
    fn prepare(root: &Path, name: &str, uuid: &str, mapping: &Mapping, ready: Option<Ready>) -> Res<PathBuf> {
        let tmp = root.join(format!(".new-{name}"));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("data-1"))?;
        fs::create_dir_all(tmp.join("wal"))?;
        let mut meta = mapping.save();
        (meta["uuid"], meta["data"]) = (json!(uuid), json!("data-1"));
        write_atomically(&tmp.join("meta.json"), &serde_json::to_vec_pretty(&meta).map_err(EsError::internal)?)?;
        tantivy::Index::create_in_dir(tmp.join("data-1"), mapping.schema())?;
        if let Some(ready) = ready && let Err(e) = Self::open_in(tmp.clone(), name).and_then(|ix| ready(&Arc::new(ix))) { let _ = fs::remove_dir_all(&tmp); return Err(e) }
        Ok(tmp)
    }

    pub fn open(root: &Path, name: &str) -> Res<Self> { Self::open_in(root.join(name), name) }
    fn open_in(dir: PathBuf, name: &str) -> Res<Self> {
        let meta: Value = serde_json::from_slice(&fs::read(dir.join("meta.json"))?).map_err(EsError::internal)?;
        let (mapping, rebuild) = Mapping::load(&meta).map_err(|e| EsError::internal(format!("[{name}]: {}", e.reason)))?;
        let data = meta["data"].as_str().ok_or_else(|| EsError::internal(format!("[{name}] has no data folder in its meta.json")))?;
        for e in fs::read_dir(&dir)? {
            // Left over from a crash while the index was being rebuilt.
            let e = e?;
            if e.file_name().to_string_lossy().starts_with("data-") && e.file_name() != data { fs::remove_dir_all(e.path())? }
        }
        let core = Core::open(&dir, data, &mapping)?;
        let payload = core.tantivy.load_metas()?.payload.unwrap_or_else(|| "0:0".into());
        let (generation, next_seq) = payload.split_once(':').and_then(|(g, s)| Some((g.parse().ok()?, s.parse().ok()?))).ok_or_else(|| EsError::internal(format!("[{name}] has an unreadable commit marker {payload:?}")))?;
        let state = State { writer: None, wal: None, generation, next_seq, pending: HashMap::new(), pending_bytes: 0, dirty: false, last_write: Instant::now(), failed: None, deleted: false, replaying: false };
        let index = Index { name: name.into(), uuid: meta["uuid"].as_str().unwrap_or_default().into(), dir, core: RwLock::new(Arc::new(core)), mapping: RwLock::new(Arc::new(mapping)), closed: AtomicBool::new(meta["closed"] == true), state: Mutex::new(state), objects: Mutex::default(), known_as: RwLock::default() };
        if rebuild {
            eprintln!("[{name}] was written by an earlier version of Speir, so it's being rebuilt");
            index.rebuild(&mut *index.state.lock().unwrap(), (*index.mapping()).clone(), true)?;
        }
        index.replay()?;
        Ok(index)
    }

    pub fn mapping(&self) -> Arc<Mapping> { self.mapping.read().unwrap().clone() }
    fn core(&self) -> Arc<Core> { self.core.read().unwrap().clone() }
    pub fn searcher(&self) -> Searcher { self.core().reader.searcher() }
    /// One of the built-in fields, which come first in every schema.
    fn field(&self, name: &str) -> Field { self.core().schema.get_field(name).expect("built-in field") }

    fn lock(&self) -> Res<MutexGuard<'_, State>> {
        let s = self.state.lock().map_err(|_| EsError::internal("an earlier write crashed; restart Speir to recover from its log"))?;
        if s.deleted { return Err(EsError::no_index(&self.name)) }
        if let Some(why) = &s.failed { return Err(EsError::new(503, "unavailable_shards_exception", format!("[{}] is read-only until a restart: {why}", self.name))) }
        Ok(s)
    }

    pub fn set_known_as(&self, aliases: Vec<String>) { *self.known_as.write().unwrap() = aliases }
    /// Whether it's called something: its own name, or that of an alias.
    pub fn is_called(&self, f: impl Fn(&str) -> bool) -> bool { f(&self.name) || self.known_as.read().unwrap().iter().any(|a| f(a)) }
    pub fn is_closed(&self) -> bool { self.closed.load(Ordering::Relaxed) }
    pub fn check_open(&self) -> Res<()> {
        if !self.is_closed() { return Ok(()) }
        let mut e = EsError::new(400, "index_closed_exception", "closed");
        e.index = Some(self.name.clone());
        Err(e)
    }
    /// How many objects in a segment have a value in a field, and how many different ones they have together. A segment
    /// never changes, so it's counted once.
    pub fn objects(&self, searcher: &Searcher, reader: &SegmentReader, slot: &str, objects: &str) -> Res<(u64, u64)> {
        let key = (reader.segment_id(), slot.to_string());
        if let Some(n) = self.objects.lock().unwrap_or_else(|e| e.into_inner()).get(&key) { return Ok(*n) }
        let n = crate::nested::counts(reader, slot, objects)?;
        let mut all = self.objects.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(id, _), _| searcher.segment_readers().iter().any(|r| r.segment_id() == *id));
        all.insert(key, n);
        Ok(n)
    }

    pub fn set_closed(&self, closed: bool) -> Res<()> {
        let mut state = self.lock()?;
        self.commit(&mut state)?;
        let before = self.closed.swap(closed, Ordering::Relaxed);
        self.save_meta(&self.mapping(), &self.core().data).inspect_err(|_| self.closed.store(before, Ordering::Relaxed))
    }

    pub fn begin(&self) -> Res<Write_<'_>> { self.check_open()?; Ok(Write_ { state: self.lock()?, index: self, searcher: self.searcher() }) }

    /// Current state of a record, including writes that aren't searchable yet.
    pub fn get(&self, id: &str) -> Res<Option<Found>> {
        let state = self.lock()?;
        self.current(&state, &self.searcher(), id)
    }

    fn current(&self, state: &State, searcher: &Searcher, id: &str) -> Res<Option<Found>> {
        if let Some(p) = state.pending.get(id) {
            let Some(s) = &p.source else { return Ok(None) };
            return Ok(Some(Found { version: p.version, seq: p.seq, routing: p.routing.clone(), source: serde_json::from_str(s).map_err(EsError::internal)? }));
        }
        let Some((addr, version, seq)) = self.lookup(searcher, id)? else { return Ok(None) };
        Ok(Some(Found { version, seq, routing: words(searcher, mapping::ROUTING, addr)?.pop(), source: self.source(searcher, addr)?.1 }))
    }

    /// (id, source) of a stored record.
    pub fn source(&self, searcher: &Searcher, addr: tantivy::DocAddress) -> Res<(String, Value)> {
        let doc: TantivyDocument = searcher.doc(addr)?;
        let id = doc.get_first(self.field(mapping::ID)).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let raw = doc.get_first(self.field(mapping::SOURCE)).and_then(|v| v.as_bytes()).unwrap_or(b"{}");
        Ok((id, serde_json::from_slice(raw).map_err(EsError::internal)?))
    }

    /// Where a record is, and the numbers of the writes. There should be one at most.
    fn versions(&self, searcher: &Searcher, id: &str) -> Res<Vec<(tantivy::DocAddress, u64)>> {
        let (term, mut out) = (Term::from_field_text(self.field(mapping::ID), id), vec![]);
        for (ord, seg) in searcher.segment_readers().iter().enumerate() {
            let Some(mut postings) = seg.inverted_index(term.field())?.read_postings(&term, IndexRecordOption::Basic)? else { continue };
            while postings.doc() != TERMINATED {
                let doc = postings.doc();
                if !seg.is_deleted(doc) { out.push((tantivy::DocAddress::new(ord as u32, doc), seg.fast_fields().u64(mapping::SEQ)?.first(doc).unwrap_or(0))) }
                postings.advance();
            }
        }
        Ok(out)
    }

    fn lookup(&self, searcher: &Searcher, id: &str) -> Res<Option<(tantivy::DocAddress, u64, u64)>> {
        let term = Term::from_field_text(self.field(mapping::ID), id);
        for (ord, seg) in searcher.segment_readers().iter().enumerate() {
            let Some(mut postings) = seg.inverted_index(term.field())?.read_postings(&term, IndexRecordOption::Basic)? else { continue };
            while postings.doc() != TERMINATED {
                let doc = postings.doc();
                if !seg.is_deleted(doc) {
                    let ff = seg.fast_fields();
                    return Ok(Some((tantivy::DocAddress::new(ord as u32, doc), ff.u64(mapping::VERSION)?.first(doc).unwrap_or(1), ff.u64(mapping::SEQ)?.first(doc).unwrap_or(0))));
                }
                postings.advance();
            }
        }
        Ok(None)
    }

    fn wal_path(&self, generation: u64) -> PathBuf { self.dir.join("wal").join(format!("{generation:012}.log")) }
    fn wal_files(&self) -> Res<Vec<(u64, PathBuf)>> {
        let mut out = vec![];
        for f in fs::read_dir(self.dir.join("wal"))? {
            let p = f?.path();
            if let Some(g) = p.file_stem().and_then(|s| s.to_str()).and_then(|s| s.parse().ok()) { out.push((g, p)) }
        }
        out.sort();
        Ok(out)
    }

    fn replay(&self) -> Res<()> {
        let mut state = self.state.lock().unwrap();
        let mut replayed = 0;
        state.replaying = true;
        if self.wal_files()?.iter().any(|(_, p)| fs::metadata(p).is_ok_and(|m| m.len() > 0)) {
            // A crash during a commit leaves files that the same commit, done again, would trip over.
            let writer = self.core().writer()?;
            writer.garbage_collect_files().wait()?;
            state.writer = Some(writer);
        }
        for (g, path) in self.wal_files()? {
            if g < state.generation { fs::remove_file(path)?; continue }
            let mut r = BufReader::new(File::open(&path)?);
            let mut line = String::new();
            while { line.clear(); r.read_line(&mut line)? } > 0 {
                // A record without its newline was cut off by the crash, so it was never acknowledged.
                if !line.ends_with('\n') { break }
                let op: Value = serde_json::from_str(&line).map_err(|e| EsError::internal(format!("{}: damaged log record: {e}", path.display())))?;
                let write = Op { id: op["id"].as_str().unwrap_or_default(), version: op["v"].as_u64().unwrap_or(1), seq: op["n"].as_u64().unwrap_or(0), routing: op["r"].as_str(), replaces: true };
                self.apply(&mut state, &write, op["s"].as_str().map(Into::into))?;
                state.next_seq = state.next_seq.max(write.seq + 1);
                replayed += 1;
            }
        }
        state.replaying = false;
        if replayed > 0 {
            eprintln!("[{}] recovered {replayed} writes from the log", self.name);
            state.generation = self.wal_files()?.last().map_or(state.generation, |(g, _)| *g);
            self.commit(&mut state)?;
        }
        Ok(())
    }

    /// Give a write to Tantivy. The log already has it, or is being replayed.
    fn apply(&self, state: &mut State, op: &Op, source: Option<Arc<str>>) -> Res<()> {
        let doc = match &source {
            None => None,
            Some(s) => {
                let value: Value = serde_json::from_str(s).map_err(EsError::internal)?;
                Some(self.build(state, op.id, op.routing, &value)?)
            }
        };
        self.apply_built(state, op, source, doc)
    }

    /// Parse a record, adding any new fields to the mapping first.
    fn build(&self, state: &mut State, id: &str, routing: Option<&str>, value: &Value) -> Res<TantivyDocument> {
        loop {
            let (doc, new) = self.mapping().document(&self.core().schema, id, routing, value)?;
            // A template can say that a new object is of a type that treats what's in it differently, so look again.
            let Some(new) = new else { return Ok(doc) };
            let before = self.mapping();
            self.update_mapping(state, &new)?;
            if self.mapping().json == before.json { return Err(EsError::internal(format!("adding the new fields of [{id}] changed nothing"))) }
        }
    }

    fn apply_built(&self, state: &mut State, op: &Op, source: Option<Arc<str>>, doc: Option<TantivyDocument>) -> Res<()> {
        let &Op { id, version, seq, routing, .. } = op;
        // One that's pending can be deleted by now, but still be in the segment that's being written.
        let replaces = op.replaces || state.pending.contains_key(id);
        if state.writer.is_none() { state.writer = Some(self.core().writer()?) }
        let writer = state.writer.as_ref().unwrap();
        if replaces { writer.delete_term(Term::from_field_text(self.field(mapping::ID), id)); }
        if let (Some(mut doc), Some(source)) = (doc, &source) {
            doc.add_bytes(self.field(mapping::SOURCE), source.as_bytes());
            doc.add_u64(self.field(mapping::VERSION), version);
            doc.add_u64(self.field(mapping::SEQ), seq);
            writer.add_document(doc)?;
        }
        state.pending_bytes += id.len() + source.as_ref().map_or(0, |s| s.len()) + 64;
        state.pending.insert(id.into(), Pending { version, seq, routing: routing.map(str::to_string), source });
        state.dirty = true;
        state.last_write = Instant::now();
        Ok(())
    }

    fn commit(&self, state: &mut State) -> Res<()> {
        if !state.dirty { return Ok(()) }
        let old = state.generation;
        if !state.replaying {
            state.wal = None; // Later writes go to the next file.
            state.generation += 1;
        }
        let payload = format!("{}:{}", state.generation, state.next_seq);
        let done = (|| -> Res<()> {
            let mut prepared = state.writer.as_mut().expect("dirty means there is a writer").prepare_commit()?;
            prepared.set_payload(&payload);
            prepared.commit()?;
            Ok(self.core().reader.reload()?)
        })();
        if let Err(e) = done { state.failed = Some(e.reason.clone()); return Err(e) }
        state.pending.clear();
        state.pending.shrink_to(1024);
        (state.pending_bytes, state.dirty) = (0, false);
        if !state.replaying { for (g, path) in self.wal_files()? { if g <= old { let _ = fs::remove_file(path); } } }
        Ok(())
    }

    pub fn refresh(&self) -> Res<()> { self.commit(&mut *self.lock()?) }

    /// Runs every second: makes recent writes searchable, and frees an idle writer's memory.
    pub fn tick(&self) -> Res<()> {
        let Ok(mut state) = self.state.try_lock() else { return Ok(()) };
        if state.deleted || state.failed.is_some() { return Ok(()) }
        self.commit(&mut state)?;
        if state.writer.is_some() && state.last_write.elapsed() > WRITER_IDLE {
            state.writer.take().unwrap().wait_merging_threads()?;
            self.core().reader.reload()?;
        } else if state.writer.is_some() {
            self.core().reader.reload()?; // Picks up finished merges, so their old files can go.
        }
        Ok(())
    }

    pub fn put_mapping(&self, add: &Value) -> Res<()> { self.update_mapping(&mut *self.lock()?, add) }

    pub fn put_settings(&self, new: &Value) -> Res<()> {
        let _state = self.lock()?;
        let mut m = (*self.mapping()).clone();
        for (k, v) in new.as_object().into_iter().flatten() { m.settings[k] = v.clone() }
        self.save_meta(&m, &self.core().data)?;
        *self.mapping.write().unwrap() = Arc::new(m);
        Ok(())
    }

    /// Make one record's latest version searchable, if it isn't yet.
    pub fn refresh_record(&self, id: &str) -> Res<()> {
        let mut state = self.lock()?;
        if state.pending.contains_key(id) { self.commit(&mut state)? }
        Ok(())
    }

    /// Makes the analyzers again, from the same settings and what's in the synonym sets now.
    pub fn new_analyzers(&self) -> Res<Analyzers> { Analyzers::from_settings(&self.mapping().settings) }
    pub fn reload_analyzers(&self) -> Res<()> {
        // Even an index that takes no more writes can do this.
        let _state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = (*self.mapping()).clone();
        m.analyzers = self.new_analyzers()?;
        *self.mapping.write().unwrap() = Arc::new(m);
        Ok(())
    }

    fn update_mapping(&self, state: &mut State, add: &Value) -> Res<()> {
        let mut m = (*self.mapping()).clone();
        if m.merge(add)? { return self.grow(state, m) }
        // Tantivy picks up a slot's analyzer when it starts a segment, so finish the current one first.
        if m.uses_special_analyzers() { self.commit(state)?; }
        let core = self.core();
        self.save_meta(&m, &core.data)?;
        m.register_analyzers(core.tantivy.tokenizers())?;
        *self.mapping.write().unwrap() = Arc::new(m);
        Ok(())
    }

    fn save_meta(&self, m: &Mapping, data: &str) -> Res<()> {
        let mut meta = m.save();
        (meta["uuid"], meta["data"]) = (json!(self.uuid), json!(data));
        if self.is_closed() { meta["closed"] = json!(true) }
        Ok(write_atomically(&self.dir.join("meta.json"), &serde_json::to_vec_pretty(&meta).map_err(EsError::internal)?)?)
    }

    /// Copy every record into a new Tantivy index with room for more fields, then switch to it. Searches carry on with
    /// the old one meanwhile; writes wait. The switch is the replacement of `meta.json`, so a crash leaves one or the other.
    fn grow(&self, state: &mut State, m: Mapping) -> Res<()> { self.rebuild(state, m, false) }
    /// With `repair`, only the last version of each record: 0.1.0 could leave an earlier one beside it.
    fn rebuild(&self, state: &mut State, m: Mapping, repair: bool) -> Res<()> {
        let started = Instant::now();
        self.commit(state)?;
        if let Some(w) = state.writer.take() { w.wait_merging_threads()?; }
        let old = self.core();
        old.reader.reload()?;
        let n: u32 = old.data.strip_prefix("data-").and_then(|n| n.parse().ok()).unwrap_or(1);
        let data = format!("data-{}", n + 1);
        let path = self.dir.join(&data);
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path)?;
        tantivy::Index::create_in_dir(&path, m.schema())?;
        let core = Core::open(&self.dir, &data, &m)?;
        let mut writer = core.writer()?;
        let searcher = old.reader.searcher();
        let field = |name: &str| core.schema.get_field(name);
        let (source_field, version_field, seq_field) = (field(mapping::SOURCE)?, field(mapping::VERSION)?, field(mapping::SEQ)?);
        for (ord, seg) in searcher.segment_readers().iter().enumerate() {
            let (version, seq) = (seg.fast_fields().u64(mapping::VERSION)?, seg.fast_fields().u64(mapping::SEQ)?);
            for d in seg.doc_ids_alive() {
                let addr = tantivy::DocAddress::new(ord as u32, d);
                let (id, source) = self.source(&searcher, addr)?;
                if repair && self.versions(&searcher, &id)?.into_iter().any(|(_, s)| s > seq.first(d).unwrap_or(0)) { continue }
                let routing = words(&searcher, mapping::ROUTING, addr)?.pop();
                let mut doc = m.document(&core.schema, &id, routing.as_deref(), &source)?.0;
                doc.add_bytes(source_field, source.to_string().as_bytes());
                doc.add_u64(version_field, version.first(d).unwrap_or(1));
                doc.add_u64(seq_field, seq.first(d).unwrap_or(0));
                writer.add_document(doc)?;
            }
        }
        let mut prepared = writer.prepare_commit()?;
        prepared.set_payload(&format!("{}:{}", state.generation, state.next_seq));
        prepared.commit()?;
        writer.wait_merging_threads()?;
        core.reader.reload()?;
        sync_dir(&self.dir)?;
        self.save_meta(&m, &data)?;
        eprintln!("[{}] made room for more fields in {:.1}s ({} records)", self.name, started.elapsed().as_secs_f32(), searcher.num_docs());
        *self.core.write().unwrap() = Arc::new(core);
        *self.mapping.write().unwrap() = Arc::new(m);
        let _ = fs::remove_dir_all(self.dir.join(&old.data));
        Ok(())
    }

    pub fn delete(&self) -> Res<()> {
        let mut state = self.lock()?;
        state.deleted = true;
        (state.writer, state.wal) = (None, None);
        let trash = self.dir.with_file_name(format!(".deleted-{}-{}", self.name, self.uuid));
        fs::rename(&self.dir, &trash)?;
        sync_dir(trash.parent().unwrap())?;
        Ok(fs::remove_dir_all(trash)?)
    }

    pub fn size_bytes(&self) -> u64 {
        fn walk(d: &Path) -> u64 {
            fs::read_dir(d).into_iter().flatten().flatten().map(|e| match e.metadata() { Ok(m) if m.is_dir() => walk(&e.path()), Ok(m) => m.len(), _ => 0 }).sum()
        }
        walk(&self.dir)
    }
}

/// A group of writes to one index, holding its write lock. Nothing is acknowledged until `finish`.
pub struct Write_<'a> {
    index: &'a Index,
    state: MutexGuard<'a, State>,
    searcher: Searcher,
}

impl Write_<'_> {
    /// (version, seq) of the live record, without reading its source.
    fn existing(&self, id: &str) -> Res<Option<(u64, u64)>> {
        match self.state.pending.get(id) {
            Some(p) => Ok(p.source.as_ref().map(|_| (p.version, p.seq))),
            None => Ok(self.index.lookup(&self.searcher, id)?.map(|(_, v, s)| (v, s))),
        }
    }

    fn log(&mut self, op: &Op, source: Option<&str>) -> Res<()> {
        let result = (|| {
            if self.state.wal.is_none() {
                let path = self.index.wal_path(self.state.generation);
                let f = fs::OpenOptions::new().create(true).append(true).open(&path)?;
                sync_dir(path.parent().unwrap())?;
                self.state.wal = Some(BufWriter::with_capacity(1 << 16, f));
            }
            let mut entry = json!({"id": op.id, "v": op.version, "n": op.seq, "s": source});
            if let Some(r) = op.routing { entry["r"] = json!(r) }
            let mut line = serde_json::to_vec(&entry)?;
            line.push(b'\n');
            self.state.wal.as_mut().unwrap().write_all(&line)
        })();
        result.map_err(|e: std::io::Error| self.fail(e))
    }
    fn fail(&mut self, e: std::io::Error) -> EsError {
        self.state.failed = Some(format!("couldn't write the log: {e}"));
        EsError::internal(format!("couldn't write the log: {e}"))
    }

    fn write(&mut self, id: &str, version: u64, routing: Option<&str>, source: Option<&Value>, replaces: bool) -> Res<u64> {
        let doc = source.map(|s| self.index.build(&mut self.state, id, routing, s)).transpose()?;
        self.searcher = self.index.searcher(); // Adding a field can commit, which moves this batch's writes to the index.
        let text: Option<Arc<str>> = source.map(|s| s.to_string().into());
        let op = Op { id, version, seq: self.state.next_seq, routing, replaces };
        self.log(&op, text.as_deref())?;
        self.state.next_seq += 1;
        if let Err(e) = self.index.apply_built(&mut self.state, &op, text, doc) {
            self.state.failed = Some(e.reason.clone());
            return Err(e);
        }
        if self.state.pending_bytes > MAX_PENDING_BYTES {
            self.sync()?;
            self.index.commit(&mut self.state)?;
            self.searcher = self.index.searcher();
        }
        Ok(op.seq)
    }

    fn check(&self, id: &str, how: &How, old: Option<(u64, u64)>) -> Res<()> {
        check_id(id)?;
        if how.routing.is_none() && self.index.mapping().needs_routing() { return Err(needs_routing(&self.index.name, id)) }
        match (how.if_seq, old) {
            (None, _) => Ok(()),
            (Some(want), Some((_, seq))) if want == (seq, 1) => Ok(()),
            (Some((want, term)), Some((_, seq))) => Err(conflict(&self.index.name, format!("[{id}]: version conflict, required seqNo [{want}], primary term [{term}]. current document has seqNo [{seq}] and primary term [1]"))),
            (Some((want, term)), None) => Err(conflict(&self.index.name, format!("[{id}]: version conflict, required seqNo [{want}], primary term [{term}]. but no document was found"))),
        }
    }

    /// A record as it is after the writes so far.
    pub fn get(&self, id: &str) -> Res<Option<Found>> { self.index.current(&self.state, &self.searcher, id) }

    pub fn put(&mut self, id: &str, source: &Value, op: OpType, how: How) -> Res<Written> {
        check_id(id)?;
        let old = self.existing(id)?;
        self.check(id, &how, old)?;
        if let (Some((v, _)), OpType::Create) = (old, op) {
            return Err(conflict(&self.index.name, format!("[{id}]: version conflict, document already exists (current version [{v}])")));
        }
        if let (Some((new, same)), Some((v, _))) = (how.version, old) && !(new > v || same && new == v) {
            return Err(conflict(&self.index.name, format!("[{id}]: version conflict, current version [{v}] is higher {} the one provided [{new}]", if same { "than" } else { "or equal to" })));
        }
        let version = how.version.map_or_else(|| old.map_or(1, |(v, _)| v + 1), |(v, _)| v);
        let seq = self.write(id, version, how.routing, Some(source), old.is_some())?;
        Ok(Written { id: id.into(), version, seq, result: if old.is_some() { "updated" } else { "created" } })
    }

    pub fn delete(&mut self, id: &str, how: How) -> Res<Written> {
        check_id(id)?;
        let old = self.existing(id)?;
        self.check(id, &how, old)?;
        let Some((v, _)) = old else { return Ok(Written { id: id.into(), version: 1, seq: self.state.next_seq.saturating_sub(1), result: "not_found" }) };
        let seq = self.write(id, v + 1, None, None, true)?;
        Ok(Written { id: id.into(), version: v + 1, seq, result: "deleted" })
    }

    /// `_update`: merge `doc` into the record, keeping every field it doesn't mention.
    pub fn update(&mut self, id: &str, body: &Value, how: How) -> Res<Written> {
        check_id(id)?;
        let obj = body.as_object().ok_or_else(|| EsError::parse("the update must be a JSON object"))?;
        for k in obj.keys() {
            if !["doc", "upsert", "doc_as_upsert", "detect_noop", "_source"].contains(&k.as_str()) {
                return Err(if k == "script" { EsError::unsupported("[script] in updates") } else { EsError::parse(format!("[UpdateRequest] unknown field [{k}]")) });
            }
        }
        let as_upsert = body["doc_as_upsert"] == true;
        let doc = match body.get("doc") {
            Some(d) if d.is_object() => d,
            _ => return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: script or doc is missing;")),
        };
        let current = self.index.current(&self.state, &self.searcher, id)?;
        if current.is_none() && !as_upsert && body.get("upsert").is_none() { return Err(EsError::new(404, "document_missing_exception", format!("[{id}]: document missing"))) }
        self.check(id, &how, current.as_ref().map(|c| (c.version, c.seq)))?;
        let Some(cur) = current else {
            return self.put(id, if as_upsert { doc } else { &body["upsert"] }, OpType::Index, how);
        };
        let mut merged = cur.source.clone();
        merge_doc(&mut merged, doc);
        if merged == cur.source && body["detect_noop"] != false {
            return Ok(Written { id: id.into(), version: cur.version, seq: cur.seq, result: "noop" });
        }
        let seq = self.write(id, cur.version + 1, how.routing.or(cur.routing.as_deref()), Some(&merged), true)?;
        Ok(Written { id: id.into(), version: cur.version + 1, seq, result: "updated" })
    }

    fn sync(&mut self) -> Res<()> {
        let Some(w) = self.state.wal.as_mut() else { return Ok(()) };
        w.flush().and_then(|_| w.get_ref().sync_data()).map_err(|e| self.fail(e))
    }

    /// Make the writes durable, and searchable too when `refresh` is set.
    pub fn finish(mut self, refresh: bool) -> Res<()> {
        self.sync()?;
        if refresh { self.index.commit(&mut self.state)? }
        Ok(())
    }
}

pub fn conflict(index: &str, why: String) -> EsError { EsError::new(409, "version_conflict_engine_exception", why).of(index) }
pub fn needs_routing(index: &str, id: &str) -> EsError { EsError::new(400, "routing_missing_exception", format!("routing is required for [{index}]/[{id}]")) }
fn check_id(id: &str) -> Res<()> {
    if id.is_empty() || id.len() > 512 { return Err(EsError::bad(if id.is_empty() { "if _id is specified it must not be empty".to_string() } else { format!("id is too long, must be no longer than 512 bytes but was: {}", id.len()) })) }
    Ok(())
}

fn merge_doc(into: &mut Value, add: &Value) {
    match (into, add) {
        (Value::Object(a), Value::Object(b)) => for (k, v) in b {
            match a.get_mut(k) { Some(old) if old.is_object() && v.is_object() => merge_doc(old, v), _ => { a.insert(k.clone(), v.clone()); } }
        },
        (a, b) => *a = b.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first write after a start replaces the record, also while files from before it are being merged.
    #[test]
    fn a_new_writer_replaces_records_during_a_merge() {
        let root = std::env::temp_dir().join(format!("speir-index-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        for round in 0..5 {
            let index = Index::create(&root, &format!("i{round}"), "u", Mapping::create(None, None).unwrap(), None).unwrap();
            let put = |ids: Vec<String>| { let mut w = index.begin().unwrap(); for id in ids { w.put(&id, &json!({"v": 1}), OpType::Index, How::default()).unwrap(); } w.finish(true).unwrap(); };
            for file in 0..9 {
                put((0..20).map(|n| format!("{file}-{n}")).collect());
                index.state.lock().unwrap().writer.as_ref().unwrap().set_merge_policy(Box::new(tantivy::indexer::NoMergePolicy));
            }
            put((0..10).map(|n| format!("small-{n}")).collect());
            // The last commit deletes something from the smallest file, and then the writer goes, as it does when it's idle.
            let mut w = index.begin().unwrap(); w.delete("small-0", How::default()).unwrap(); w.finish(true).unwrap();
            index.state.lock().unwrap().writer.take().unwrap().wait_merging_threads().unwrap();
            put(vec!["small-1".into()]);
            index.state.lock().unwrap().writer.take().unwrap().wait_merging_threads().unwrap();
            index.core().reader.reload().unwrap();
            assert!(index.searcher().segment_readers().len() < 9, "the files should have been merged");
            let versions = |index: &Index, id: &str| index.versions(&index.searcher(), id).unwrap().len();
            assert_eq!((versions(&index, "small-1"), versions(&index, "small-0"), index.searcher().num_docs()), (1, 0, 189));
            // What 0.1.0 could leave behind: another version of a record. Opening its data keeps the last one.
            let mut writer = index.core().writer().unwrap();
            let field = |name: &str| index.field(name);
            for (seq, v) in [(999_998, 7), (999_999, 8)] {
                let mut doc = index.mapping().document(&index.core().schema, "small-1", None, &json!({"v": v})).unwrap().0;
                doc.add_bytes(field(mapping::SOURCE), json!({"v": v}).to_string().as_bytes()); doc.add_u64(field(mapping::VERSION), 3); doc.add_u64(field(mapping::SEQ), seq);
                writer.add_document(doc).unwrap();
            }
            let mut last = writer.prepare_commit().unwrap(); last.set_payload("99:1000000"); last.commit().unwrap(); writer.wait_merging_threads().unwrap();
            index.core().reader.reload().unwrap(); assert_eq!(versions(&index, "small-1"), 3);
            let meta = root.join(format!("i{round}/meta.json"));
            let mut old: Value = serde_json::from_slice(&fs::read(&meta).unwrap()).unwrap(); old["format"] = json!(1); fs::write(&meta, old.to_string()).unwrap();
            drop(index);
            let index = Index::open(&root, &format!("i{round}")).unwrap();
            assert_eq!((versions(&index, "small-1"), index.searcher().num_docs(), index.get("small-1").unwrap().unwrap().source), (1, 189, json!({"v": 8})));
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
