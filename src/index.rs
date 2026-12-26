//! One index on disk: a Tantivy index, its mapping, and a write-ahead log.
//!
//! A write is acknowledged once it is in the log and fsynced. It becomes searchable at the next commit (`?refresh`,
//! or within a second). A commit starts a new log file and records that file's number inside Tantivy's own atomic
//! commit, so on startup exactly the writes after the last commit are replayed.
use crate::analysis::Analyzers;
use crate::error::{EsError, Res, token};
use crate::mapping::{self, FieldDef, Mapping};
use crate::painless::Rules;
use crate::scripts::updates::{self, Changer, Record};
use crate::vectors::{as_kept, put_back, take_out};
use serde_json::{Map, Value, json};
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
/// How many values a column can have in one file.
const MOST_VALUES: usize = u32::MAX as usize;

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
        let tantivy = tantivy::Index::open(crate::ahead::Folder(tantivy::directory::MmapDirectory::open_with_madvice(dir.join(data), memmap2::Advice::Random).map_err(EsError::internal)?))?;
        mapping.register_analyzers(tantivy.tokenizers())?;
        let reader = tantivy.reader_builder().reload_policy(ReloadPolicy::Manual).doc_store_cache_num_blocks(8).try_into()?;
        Ok(Core { data: data.into(), schema: tantivy.schema(), tantivy, reader })
    }
    fn writer(&self, mapping: &Mapping) -> Res<IndexWriter<TantivyDocument>> {
        let options = IndexWriterOptions::builder().num_worker_threads(1).num_merge_threads(1).memory_budget_per_thread(WRITER_MEMORY).build();
        let writer = self.tantivy.writer_with_options(options)?;
        let mut policy = LogMergePolicy::default();
        policy.set_del_docs_ratio_before_merge(0.25);
        // A dozen files can become one.
        if let Some(most) = most_records(mapping) { policy.set_max_docs_before_merge((most / 16).clamp(1000, 10_000_000)) }
        writer.set_merge_policy(Box::new(policy));
        // Tantivy gives the first operation the number of the last commit. A merge that starts before the next commit then
        // takes it for done in the files that commit deleted from, and a deleted record comes back. So the first one is a
        // deletion that nothing matches: an id is never empty.
        writer.delete_term(Term::from_field_text(self.schema.get_field(mapping::ID)?, ""));
        Ok(writer)
    }
}

/// How many records can be in one file, when there are vectors: those are many values each.
fn most_records(mapping: &Mapping) -> Option<usize> {
    // (A nested field can have many of them in a record.)
    mapping.vectors().filter_map(|f| Some(f.space()?.most_words() * if f.nested.is_some() { 16 } else { 1 })).max().map(|n| MOST_VALUES / n)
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
    /// The versions of records that were deleted in the last minute: whatever is saved in their place goes on from there.
    gone: HashMap<String, (u64, Instant)>,
    /// Reading the log back after a crash. Until that's finished a commit keeps the log and its number, because
    /// another crash has to start over from it.
    replaying: bool,
}

/// How long the version of a deleted record is remembered, as in Elasticsearch, and of how many at most.
const GONE: Duration = Duration::from_secs(60);
const MOST_GONE: usize = 100_000;
impl State { fn gone_as(&mut self, id: &str, version: u64) { if self.gone.len() < MOST_GONE || self.gone.contains_key(id) { self.gone.insert(id.into(), (version, Instant::now())); } } }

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

/// What an update comes down to for a record.
pub enum Change {
    /// Nothing is written, and this is the answer.
    Done(Written),
    /// Save this. `seq` is that of the record that it's in place of.
    Put { source: Value, routing: Option<String>, seq: Option<u64> },
    Delete { routing: Option<String> },
}

pub struct Found {
    pub version: u64,
    pub seq: u64,
    pub routing: Option<String>,
    /// What the index keeps of it, and all of it if that's something else.
    pub source: Value,
    pub whole: Option<Value>,
}
impl Found {
    fn new(m: &Mapping, version: u64, seq: u64, routing: Option<String>, source: Value) -> Self { if m.keeps_all() { Found { version, seq, routing, source, whole: None } } else { Found { version, seq, routing, source: m.kept(&source).unwrap_or(json!({})), whole: Some(source) } } }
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
        let meta: Value = crate::json::own(&fs::read(dir.join("meta.json"))?).map_err(EsError::internal)?;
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
        let state = State { writer: None, wal: None, generation, next_seq, pending: HashMap::new(), pending_bytes: 0, dirty: false, last_write: Instant::now(), failed: None, deleted: false, gone: HashMap::new(), replaying: false };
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
        self.once(searcher, reader, slot, || crate::nested::counts(reader, slot, objects))
    }
    /// The same for something else about a slot that has two numbers.
    pub fn once(&self, searcher: &Searcher, reader: &SegmentReader, slot: &str, count: impl FnOnce() -> tantivy::Result<(u64, u64)>) -> Res<(u64, u64)> {
        let key = (reader.segment_id(), slot.to_string());
        if let Some(n) = self.objects.lock().unwrap_or_else(|e| e.into_inner()).get(&key) { return Ok(*n) }
        let n = count()?;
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
            return Ok(Some(Found::new(&self.mapping(), p.version, p.seq, p.routing.clone(), { let mut v = crate::json::own(s.as_bytes()).map_err(EsError::internal)?; as_kept(&self.mapping(), &mut v); v })));
        }
        let Some((addr, version, seq)) = self.lookup(searcher, id)? else { return Ok(None) };
        Ok(Some(Found::new(&self.mapping(), version, seq, words(searcher, mapping::ROUTING, addr)?.pop(), self.source(&self.mapping(), searcher, addr, &|_| true)?.1)))
    }

    /// (id, source) of a stored record, with the vectors of the fields that `vectors` is true for.
    pub fn source(&self, m: &Mapping, searcher: &Searcher, addr: tantivy::DocAddress, vectors: &dyn Fn(&FieldDef) -> bool) -> Res<(String, Value)> {
        let doc: TantivyDocument = searcher.doc(addr)?;
        let id = doc.get_first(self.field(mapping::ID)).and_then(|v| v.as_str()).unwrap_or_default().to_string();
        let raw = doc.get_first(self.field(mapping::SOURCE)).and_then(|v| v.as_bytes()).unwrap_or(b"{}");
        let mut source = crate::json::own(raw).map_err(EsError::internal)?;
        put_back(m, searcher.segment_reader(addr.segment_ord), addr.doc_id, &mut source, vectors)?;
        Ok((id, source))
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
            let writer = self.core().writer(&self.mapping())?;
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
                let op: Value = crate::json::own(line.as_bytes()).map_err(|e| EsError::internal(format!("{}: damaged log record: {e}", path.display())))?;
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
                let value: Value = crate::json::own(s.as_bytes()).map_err(EsError::internal)?;
                Some(self.build(state, op.id, op.routing, &value)?)
            }
        };
        self.apply_built(state, op, source, doc)
    }

    /// Parse a record, adding any new fields to the mapping first. If it has vectors, what's stored is the record without them.
    fn build(&self, state: &mut State, id: &str, routing: Option<&str>, value: &Value) -> Res<TantivyDocument> {
        loop {
            let before = self.mapping();
            let (mut doc, new) = match before.document(&self.core().schema, id, routing, value) {
                // It was accepted before the crash, when the mapping was another one.
                Err(_) if state.replaying => {
                    let (mut doc, kept) = again(&before, &self.core().schema, id, routing, value.clone())?;
                    doc.add_bytes(self.field(mapping::SOURCE), kept.to_string().as_bytes());
                    return Ok(doc)
                }
                parsed => parsed?,
            };
            // A template can say that a new object is of a type that treats what's in it differently, so look again.
            let Some(new) = new else {
                if let Some(slim) = take_out(&before, value) { doc.add_bytes(self.field(mapping::SOURCE), slim.to_string().as_bytes()) }
                return Ok(doc)
            };
            self.update_mapping(state, &new)?;
            if self.mapping().json == before.json { return Err(EsError::internal(format!("adding the new fields of [{id}] changed nothing"))) }
        }
    }

    fn apply_built(&self, state: &mut State, op: &Op, source: Option<Arc<str>>, doc: Option<TantivyDocument>) -> Res<()> {
        let &Op { id, version, seq, routing, .. } = op;
        // One that's pending can be deleted by now, but still be in the segment that's being written.
        let replaces = op.replaces || state.pending.contains_key(id);
        if state.writer.is_none() { state.writer = Some(self.core().writer(&self.mapping())?) }
        let writer = state.writer.as_ref().unwrap();
        if replaces { writer.delete_term(Term::from_field_text(self.field(mapping::ID), id)); }
        if let (Some(mut doc), Some(source)) = (doc, &source) {
            if doc.get_first(self.field(mapping::SOURCE)).is_none() { doc.add_bytes(self.field(mapping::SOURCE), source.as_bytes()) }
            doc.add_u64(self.field(mapping::VERSION), version);
            doc.add_u64(self.field(mapping::SEQ), seq);
            writer.add_document(doc)?;
        }
        if source.is_some() { state.gone.remove(id); } else { state.gone_as(id, version) }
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

    /// Put what's in many files into fewer, which takes less space and is faster to search. With `only_deleted`, write those
    /// again that have more than a tenth of deleted records.
    pub fn merge(&self, most: usize, only_deleted: bool) -> Res<()> {
        // A file goes when the last of its records is deleted. If that was being merged, look again at what there is.
        for _ in 0..3 { if self.merge_now(most, only_deleted)? { break } }
        Ok(self.core().reader.reload()?)
    }
    /// `false` if some of the files went away meanwhile.
    fn merge_now(&self, most: usize, only_deleted: bool) -> Res<bool> {
        let running: Vec<_> = {
            let mut state = self.lock()?;
            self.commit(&mut state)?;
            // Not while others are being merged.
            if let Some(w) = state.writer.take() { w.wait_merging_threads()? }
            let (core, mapping) = (self.core(), self.mapping());
            let mut files = core.tantivy.searchable_segment_metas()?;
            files.sort_by_key(|f| f.num_docs());
            let mut groups: Vec<Vec<_>> = vec![];
            if only_deleted {
                groups.extend(files.iter().filter(|f| f.num_deleted_docs() * 10 > f.max_doc()).map(|f| vec![f.id()]));
            } else if files.len() > most || most == 1 && files.iter().any(|f| f.num_deleted_docs() > 0) {
                let (room, mut taken) = (most_records(&mapping).unwrap_or(MOST_VALUES), usize::MAX);
                for f in &files[..files.len() + 1 - most] {
                    taken = taken.saturating_add(f.num_docs() as usize);
                    if taken > room { groups.push(vec![]); taken = f.num_docs() as usize }
                    groups.last_mut().expect("the first one doesn't fit in no group").push(f.id());
                }
                groups.retain(|g| g.len() > 1 || files.iter().any(|f| f.id() == g[0] && f.num_deleted_docs() > 0));
            }
            // The ones that were running may have done it already.
            if groups.is_empty() { return Ok(true) }
            let mut writer = core.writer(&mapping)?;
            let running = groups.iter().map(|g| writer.merge(g)).collect();
            (state.writer, state.last_write) = (Some(writer), Instant::now());
            running
        };
        // Writes go on meanwhile.
        let mut all = true;
        for m in running { match m.wait() { Err(tantivy::TantivyError::InvalidArgument(_)) => all = false, done => { done?; } } }
        Ok(all)
    }

    /// Runs every second: makes recent writes searchable, and frees an idle writer's memory.
    pub fn tick(&self) -> Res<()> {
        let Ok(mut state) = self.state.try_lock() else { return Ok(()) };
        if state.deleted || state.failed.is_some() { return Ok(()) }
        state.gone.retain(|_, (_, at)| at.elapsed() < GONE);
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
        let (started, m) = (Instant::now(), Arc::new(m));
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
        let mut writer = core.writer(&m)?;
        let before = self.mapping();
        let searcher = old.reader.searcher();
        let field = |name: &str| core.schema.get_field(name);
        let (source_field, version_field, seq_field) = (field(mapping::SOURCE)?, field(mapping::VERSION)?, field(mapping::SEQ)?);
        for (ord, seg) in searcher.segment_readers().iter().enumerate() {
            let (version, seq) = (seg.fast_fields().u64(mapping::VERSION)?, seg.fast_fields().u64(mapping::SEQ)?);
            for d in seg.doc_ids_alive() {
                let addr = tantivy::DocAddress::new(ord as u32, d);
                let (id, source) = self.source(&before, &searcher, addr, &|_| true)?;
                if repair && self.versions(&searcher, &id)?.into_iter().any(|(_, s)| s > seq.first(d).unwrap_or(0)) { continue }
                let routing = words(&searcher, mapping::ROUTING, addr)?.pop();
                let (mut doc, source) = again(&m, &core.schema, &id, routing.as_deref(), source)?;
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
        *self.mapping.write().unwrap() = m;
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

    /// Keep the files that it's made of now in this folder, with everything that was saved so far.
    pub fn keep_in(&self, folder: &Path) -> Res<()> {
        use crate::api::backup::keep;
        let mut state = self.lock()?;
        // Then the log is empty, and nothing has to be replayed.
        self.commit(&mut state)?;
        let (core, meta) = (self.core(), Path::new("meta.json"));
        let (from, to) = (self.dir.join(&core.data), folder.join(&core.data));
        // Files can still be merged in the background. If that's done before they're all kept, start again.
        for _ in 0..100 {
            let _ = fs::remove_dir_all(folder);
            fs::create_dir_all(&to)?;
            fs::create_dir(folder.join("wal"))?;
            let now = fs::read(from.join(meta))?;
            let mut names: Vec<PathBuf> = vec![meta.into()];
            for f in core.tantivy.load_metas()?.segments.iter().flat_map(|s| s.list_files()) {
                // (It also names those that are only there while a file is written.)
                match keep(&from.join(&f), &to.join(&f)) { Ok(()) => names.push(f), Err(e) if e.kind() == std::io::ErrorKind::NotFound => {} Err(e) => return Err(e.into()) }
            }
            if fs::read(from.join(meta))? != now { continue }
            fs::write(to.join(meta), now)?;
            // Tantivy only cleans up what's in this list.
            fs::write(to.join(".managed.json"), serde_json::to_vec(&names).map_err(EsError::internal)?)?;
            return Ok(keep(&self.dir.join(meta), &folder.join(meta))?);
        }
        Err(EsError::internal(format!("the files of [{}] keep changing", self.name)))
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

    /// The version of a record that was deleted a moment ago.
    fn was(&self, id: &str) -> Option<u64> { self.state.gone.get(id).filter(|(_, at)| at.elapsed() < GONE).map(|(v, _)| *v) }
    /// The version that a write gives a record, if it may.
    fn next_version(&self, id: &str, how: &How, now: Option<u64>) -> Res<u64> {
        let now = now.or_else(|| self.was(id));
        let Some((new, same)) = how.version else { return Ok(now.map_or(1, |v| v + 1)) };
        match now {
            Some(v) if new < v || !same && new == v => Err(conflict(&self.index.name, format!("[{id}]: version conflict, current version [{v}] is higher {} the one provided [{new}]", if same { "than" } else { "or equal to" }))),
            _ => Ok(new),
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
        let version = self.next_version(id, &how, old.map(|(v, _)| v))?;
        let seq = self.write(id, version, how.routing, Some(source), old.is_some())?;
        Ok(Written { id: id.into(), version, seq, result: if old.is_some() { "updated" } else { "created" } })
    }

    pub fn delete(&mut self, id: &str, how: How) -> Res<Written> {
        check_id(id)?;
        let old = self.existing(id)?;
        self.check(id, &how, old)?;
        let version = self.next_version(id, &how, old.map(|(v, _)| v))?;
        if old.is_none() {
            // As in Elasticsearch, this counts as a write.
            self.state.gone_as(id, version);
            self.state.next_seq += 1;
            return Ok(Written { id: id.into(), version, seq: self.state.next_seq - 1, result: "not_found" })
        }
        let seq = self.write(id, version, None, None, true)?;
        Ok(Written { id: id.into(), version, seq, result: "deleted" })
    }

    /// `_update`: merge `doc` into the record, keeping every field it doesn't mention, or let a script change it.
    pub fn update(&mut self, id: &str, body: &Value, how: How) -> Res<Written> { let new = self.change(id, body, how)?; self.carry_out(id, new, how) }
    pub fn carry_out(&mut self, id: &str, new: Change, how: How) -> Res<Written> {
        match new {
            Change::Done(w) => Ok(w),
            Change::Put { source, routing, .. } => self.put(id, &source, OpType::Index, How { routing: routing.as_deref(), ..how }),
            Change::Delete { routing } => self.delete(id, How { routing: routing.as_deref(), ..how }),
        }
    }
    /// Work out what an update does, without doing it.
    pub fn change(&self, id: &str, body: &Value, how: How) -> Res<Change> {
        check_id(id)?;
        let obj = body.as_object().ok_or_else(|| EsError::parse("the update must be a JSON object"))?;
        for k in obj.keys() {
            if !["doc", "script", "scripted_upsert", "upsert", "doc_as_upsert", "detect_noop", "_source"].contains(&k.as_str()) { return Err(EsError::parse(format!("[UpdateRequest] unknown field [{k}]"))) }
        }
        let as_upsert = body["doc_as_upsert"] == true;
        if let Some(script) = obj.get("script") { return self.scripted(id, script, obj, how) }
        let doc = match body.get("doc") {
            Some(d) if d.is_object() => d,
            _ => return Err(EsError::new(400, "action_request_validation_exception", "Validation Failed: 1: script or doc is missing;")),
        };
        let current = self.index.current(&self.state, &self.searcher, id)?;
        if current.is_none() && !as_upsert && body.get("upsert").is_none() { return Err(EsError::new(404, "document_missing_exception", format!("[{id}]: document missing"))) }
        self.check(id, &how, current.as_ref().map(|c| (c.version, c.seq)))?;
        let Some(cur) = current else { return Ok(Change::Put { source: if as_upsert { doc } else { &body["upsert"] }.clone(), routing: how.routing.map(str::to_string), seq: None }) };
        self.has_source(id)?;
        let mut merged = cur.source.clone();
        merge_doc(&mut merged, doc);
        if merged == cur.source && body["detect_noop"] != false {
            return Ok(Change::Done(Written { id: id.into(), version: cur.version, seq: cur.seq, result: "noop" }));
        }
        Ok(Change::Put { source: merged, routing: how.routing.map(str::to_string).or(cur.routing), seq: Some(cur.seq) })
    }

    fn has_source(&self, id: &str) -> Res<()> { if self.index.mapping().keeps_none() { Err(EsError::new(400, "document_source_missing_exception", format!("[{id}]: document source missing")).of(&self.index.name)) } else { Ok(()) } }
    fn scripted(&self, id: &str, script: &Value, body: &Map<String, Value>, how: How) -> Res<Change> {
        let wrong = |why: String| EsError::new(400, "x_content_parse_exception", format!("[UpdateRequest] {why}"));
        let of = |k: &str, v: &Value| wrong(format!("{k} doesn't support values of type: {}", token(v)));
        if !script.is_string() && !script.is_object() { return Err(of("script", script)) }
        if let Value::Object(o) = script && !o.contains_key("source") && !o.contains_key("id") { return Err(wrong("failed to parse field [script]: must specify either [source] for an inline script or [id] for a stored script".into())) }
        if let Some(p) = script.get("params").filter(|p| !p.is_object() && !p.is_null()) { return Err(wrong(format!("failed to parse field [script]: [script] params doesn't support values of type: {}", token(p)))) }
        let upsert = match body.get("upsert") { None => None, Some(v @ Value::Object(_)) => Some(v), Some(v) => return Err(of("upsert", v)) };
        let runs = match body.get("scripted_upsert") { None => false, Some(Value::Bool(b)) => *b, Some(Value::String(s)) => match s.as_str() { "true" => true, "false" => false, s => return Err(wrong(format!("failed to parse field [scripted_upsert]: Failed to parse value [{s}] as only [true] or [false] are allowed."))) }, Some(v) => return Err(of("scripted_upsert", v)) };
        let invalid = if body.contains_key("doc") { "can't provide both script and doc" } else if body.get("doc_as_upsert").is_some_and(|d| *d == true) { "doc must be specified if doc_as_upsert is enabled" } else if upsert.is_some() && how.if_seq.is_some() { "upsert requests don't support `if_seq_no` and `if_primary_term`" } else { "" };
        if !invalid.is_empty() { return Err(EsError::new(400, "action_request_validation_exception", format!("Validation Failed: 1: {invalid};"))) }
        let current = self.index.current(&self.state, &self.searcher, id)?;
        if current.is_none() && upsert.is_none() { return Err(EsError::new(404, "document_missing_exception", format!("[{id}]: document missing"))) }
        self.check(id, &how, current.as_ref().map(|c| (c.version, c.seq)))?;
        let run = |r: Record| Changer::new(&updates::of_update(script)?, Rules::One).change(&r).map_err(updates::executed);
        let Some(cur) = current else {
            let new = upsert.expect("checked above");
            let put = |source: Value| Ok(Change::Put { source, routing: how.routing.map(str::to_string), seq: None });
            if !runs { return put(new.clone()) }
            let r = run(Record { index: self.index.name.clone(), id: Some(id.into()), version: None, routing: None, op: Some("create".into()), source: new.clone() })?;
            // (It wasn't there, and it still isn't.)
            if r.op.as_deref() != Some("create") { return Ok(Change::Done(Written { id: id.into(), version: 0, seq: 0, result: "nothing" })) }
            return put(r.source)
        };
        self.has_source(id)?;
        let routing = how.routing.map(str::to_string).or_else(|| cur.routing.clone());
        let r = run(Record { index: self.index.name.clone(), id: Some(id.into()), version: Some(cur.version as i64), routing: cur.routing.clone(), op: Some("index".into()), source: cur.source.clone() })?;
        Ok(match r.op.as_deref() {
            Some("index") => Change::Put { source: r.source, routing, seq: Some(cur.seq) },
            Some("delete") => Change::Delete { routing },
            _ => Change::Done(Written { id: id.into(), version: cur.version, seq: cur.seq, result: "noop" }),
        })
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
/// A record that was accepted before, for other fields than there were then, and what to store of it. One of them can be new
/// to a value that it had already, and not be able to take it. Then what's under that name isn't in the index, as before.
fn again(m: &Arc<Mapping>, schema: &Schema, id: &str, routing: Option<&str>, source: Value) -> Res<(TantivyDocument, Value)> {
    if let Ok(doc) = m.accepted(schema, id, routing, &source) { return Ok((doc, take_out(m, &source).unwrap_or(source))) }
    let fits = |k: &str, v: &Value| m.accepted(schema, id, routing, &json!({k: v})).is_ok();
    let some: Value = source.as_object().into_iter().flatten().filter(|(k, v)| fits(k, v)).map(|(k, v)| (k.clone(), v.clone())).collect();
    let doc = m.accepted(schema, id, routing, &some)?;
    let mut all = source;
    if let (Some(Value::Object(slim)), Value::Object(all)) = (take_out(m, &some), &mut all) { for (k, v) in slim { all.insert(k, v); } }
    Ok((doc, all))
}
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

    /// Merging on request leaves as few files as were asked for, without what was deleted, also when some are being written.
    #[test]
    fn merging_on_request() {
        let root = std::env::temp_dir().join(format!("speir-merge-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let index = Index::create(&root, "i", "u", Mapping::create(None, None).unwrap(), None).unwrap();
        let put = |ids: std::ops::Range<usize>, v: i32| { let mut w = index.begin().unwrap(); for n in ids { w.put(&n.to_string(), &json!({"v": v}), OpType::Index, How::default()).unwrap(); } w.finish(true).unwrap(); };
        let files = || { let mut all: Vec<_> = index.searcher().segment_readers().iter().map(|s| (s.num_docs(), s.num_deleted_docs())).collect(); all.sort(); all };
        // Without Tantivy's own, which would be sooner.
        let still = || index.state.lock().unwrap().writer.as_ref().unwrap().set_merge_policy(Box::new(tantivy::indexer::NoMergePolicy));
        put(0..1, 0); still(); put(0..150, 1); put(0..75, 2);
        assert_eq!(files(), [(75, 0), (75, 75)]);
        index.merge(2, false).unwrap(); assert_eq!(files(), [(75, 0), (75, 75)]);
        index.merge(0, true).unwrap(); assert!(files().iter().all(|f| f.1 == 0));
        put(0..10, 3); still(); put(10..11, 3); put(11..12, 3); assert!(files().len() > 2);
        index.merge(2, false).unwrap(); assert!(files().len() <= 2);
        index.merge(1, false).unwrap(); assert_eq!(files(), [(150, 0)]);
        std::thread::scope(|s| {
            s.spawn(|| for n in 0..60 { put(n..n + 90, n as i32) });
            for _ in 0..20 { index.merge(1, false).unwrap() }
        });
        index.merge(1, false).unwrap(); assert_eq!(files(), [(150, 0)]);
        assert_eq!(index.get("148").unwrap().unwrap().source, json!({"v": 59}));
        fs::remove_dir_all(&root).unwrap();
    }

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
            let mut writer = index.core().writer(&index.mapping()).unwrap();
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
