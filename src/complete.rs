//! `completion` fields and their suggester: what might be meant while somebody is still typing.
//!
//! Each input is one word in the index: the way it's looked for, its weight, its place in the list and the text itself,
//! with zeros between them. Which inputs a typo finds, and what they score, follows Apache Lucene (see NOTICE).
use crate::analysis::{Analyzers, tokens};
use crate::error::{EsError, Res};
use crate::fields::single;
use crate::mapping::{FieldDef, Type, keyword};
use crate::query::{Ctx, Opts, check};
use crate::score::java_order;
use crate::regexp::{Flags, translate};
use crate::suggest::number;
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, HashSet};
use tantivy::postings::TermInfo;
use tantivy::schema::IndexRecordOption;
use tantivy::{DocAddress, DocSet, TERMINATED};

/// What's between two words, and what can't be in an input because of it.
const NEXT: char = '\u{1f}';
const TAKEN: [char; 3] = ['\0', '\u{1e}', NEXT];

/// The way an input is looked for: its words as the analyzer leaves them. A word that it drops leaves its place empty.
fn form(analyzers: &Analyzers, analyzer: &str, spaces: bool, gaps: bool, text: &str) -> Res<Option<String>> {
    let analyzer = analyzers.get(analyzer)?;
    let words = tokens(&analyzer, text);
    let Some(last) = words.last().map(|t| t.position) else { return Ok(None) };
    // Dropped words at the end: see where one more word would go.
    let end = if gaps { tokens(&analyzer, &format!("{text} zz")).last().map_or(last, |t| t.position.max(last + 1) - 1) } else { last };
    let (mut out, mut at) = (String::new(), 0);
    for (i, t) in words.iter().enumerate() {
        let steps = if gaps { t.position - at } else { (i > 0) as usize };
        if spaces { out.extend(std::iter::repeat_n(NEXT, steps)) }
        out.push_str(&t.text);
        at = t.position;
    }
    if spaces { out.extend(std::iter::repeat_n(NEXT, end - at)) }
    Ok(Some(out))
}

/// The words to index for one value of a field, `n` of which there are already. The flag says that something was blank,
/// and so left out.
pub fn entries(analyzers: &Analyzers, f: &FieldDef, v: &Value, mut n: usize) -> Res<(Vec<String>, bool)> {
    let Type::Completion { analyzer, spaces, gaps, longest, .. } = &f.ty else { unreachable!("only for completion fields") };
    let bad = |why: String| EsError::doc(format!("failed to parse field [{}] of type [completion]: {why}", f.path));
    let mut inputs: Vec<(&str, u32)> = vec![];
    for v in match v { Value::Array(a) => a.iter().collect(), one => vec![one] } {
        let (mut texts, mut weight) = (vec![], 1);
        match v {
            Value::String(s) => texts.push(s.as_str()),
            Value::Object(o) => for (k, v) in o {
                match (k.as_str(), v) {
                    ("input", Value::String(s)) => texts.push(s),
                    ("input", Value::Array(a)) => for v in a { texts.push(v.as_str().ok_or_else(|| bad(format!("input array must have string values, but was [{v}]")))?) },
                    ("input", v) => return Err(bad(format!("input must be a string or array, but was [{v}]"))),
                    ("weight", v @ (Value::Number(_) | Value::String(_))) => {
                        let n = v.as_i64().or_else(|| v.as_str()?.parse().ok()).ok_or_else(|| bad(format!("weight must be an integer, but was [{v}]")))?;
                        weight = u32::try_from(n).ok().filter(|n| *n <= i32::MAX as u32).ok_or_else(|| bad(format!("weight must be in the interval [0..2147483647], but was [{n}]")))?;
                    }
                    ("weight", v) => return Err(bad(format!("weight must be a number or string, but was [{v}]"))),
                    ("contexts", _) => return Err(bad(format!("contexts field is not supported for field: [{}]", f.path))),
                    _ => return Err(bad(format!("unknown field name [{k}], must be one of [contexts, weight, input]"))),
                }
            },
            v => return Err(bad(format!("expected text or object, but got {v}"))),
        }
        for t in texts { match inputs.iter_mut().find(|(have, _)| *have == t) { Some((_, w)) => *w = weight.max(*w), None => inputs.push((t, weight)) } }
    }
    // Which of two that only differ in capitals is shown depends on this.
    java_order(&mut inputs, 2, |(t, _)| t);
    let (mut out, mut blank) = (vec![], false);
    for (text, weight) in inputs {
        if text.trim_matches(|c: char| c <= ' ').is_empty() { blank = true; continue }
        let mut units = 0;
        let text: String = text.chars().take_while(|c| { let fits = units < *longest; units += c.len_utf16(); fits }).collect();
        if let Some(c) = text.chars().find(|c| TAKEN.contains(c)) { return Err(bad(format!("Illegal input [{text}]: 0x{:x} is a reserved character", c as u32))) }
        let Some(form) = form(analyzers, analyzer, *spaces, *gaps, &text)? else { continue };
        let entry = format!("{}\0{weight}\0{n}\0{text}", keyword(f, form)?);
        if entry.len() > 65_000 { return Err(bad("Speir doesn't support an input of this length".into())) }
        out.push(entry);
        n += 1;
    }
    Ok((out, blank))
}

/// The start of an input, give or take some typos.
struct Near { letters: Vec<u32>, exact: usize, edits: usize, swaps: bool, whole: bool, by_char: bool }
impl Near {
    /// Whether an input starts like this, and then how many letters at its start are right. The second value is how much
    /// of it settled that. Lucene counts bytes, unless it's told to be [unicode_aware].
    fn check(&self, form: &str) -> (Option<usize>, usize) {
        let near = |end: usize| (Some(self.letters.iter().zip(form.bytes()).take_while(|(a, b)| **a == u32::from(*b)).count().min(end)), end);
        let (head, tail) = self.letters.split_at(if self.whole { self.letters.len() } else { self.exact });
        let settled = self.whole || tail.len() <= self.edits;
        if head.is_empty() && settled { return near(0) }
        let mut letters: Box<dyn Iterator<Item = (u32, usize)>> = if self.by_char { Box::new(form.char_indices().map(|(i, c)| (c as u32, i + c.len_utf8()))) } else { Box::new(form.bytes().enumerate().map(|(i, b)| (b.into(), i + 1))) };
        for (i, c) in head.iter().enumerate() {
            let Some((x, end)) = letters.next() else { return (None, form.len() + 1) };
            if x != *c { return (None, end) }
            if settled && i + 1 == head.len() { return near(end) }
        }
        // How many changes make so much of the text into so much of the input.
        let mut row: Vec<usize> = (0..=tail.len()).collect();
        let (mut above, mut before) = (vec![usize::MAX / 2; row.len()], None);
        for (x, end) in letters {
            let mut next = vec![row[0] + 1];
            for (i, c) in tail.iter().enumerate() {
                let mut n = (row[i] + (*c != x) as usize).min(row[i + 1] + 1).min(next[i] + 1);
                if self.swaps && i > 0 && before == Some(*c) && tail[i - 1] == x { n = n.min(above[i - 1] + 1) }
                next.push(n);
            }
            (above, row, before) = (row, next, Some(x));
            if row[tail.len()] <= self.edits { return near(end) }
            if row.iter().chain(above.iter().filter(|_| self.swaps)).all(|n| *n > self.edits) { return (None, end) }
        }
        (None, form.len() + 1)
    }
}
enum Look { Start(String), Near(Near), Like(regex::Regex) }

/// What a `completion` suggestion asks for.
pub struct Complete { field: String, analyzer: Option<String>, size: usize, unique: bool, fuzzy: Option<Opts<'static>>, flags: Flags }
pub struct Found { pub text: String, pub score: f32, pub at: DocAddress, seq: u64 }
/// Inputs that are looked for the same way and weigh the same: where the index has them, and each one's place and text.
type Alike = Vec<(usize, TermInfo, usize, String)>;

fn yes(o: &Opts, k: &str, default: bool) -> Res<bool> { match o.get(k) { None => Ok(default), Some(Value::Bool(b)) => Ok(*b), Some(Value::String(s)) if s == "true" || s == "false" => Ok(s == "true"), Some(v) => Err(EsError::parse(format!("[{k}] must be true or false, got {v}"))) } }
fn limit(o: &Opts) -> Res<()> { if number(o, "max_determinized_states", 10_000usize)? < 10_000 { return Err(EsError::unsupported("[max_determinized_states] under 10000 in [completion]")) } Ok(()) }

impl Complete {
    pub fn parse(o: &Opts) -> Res<Self> {
        check(o, "completion", &["field", "analyzer", "size", "shard_size", "skip_duplicates", "fuzzy", "regex", "contexts"])?;
        let field = o.get("field").and_then(Value::as_str).filter(|f| !f.is_empty()).ok_or_else(|| EsError::new(400, "parse_exception", "the required field option [field] is missing"))?.to_string();
        if o.get("contexts").is_some_and(|c| c != &json!({})) { return Err(EsError::bad(format!("suggester [{field}] doesn't expect any context"))) }
        let positive = |k: &str, d: usize| match number(o, k, d as f64)? { n if n >= 1.0 => Ok(n as usize), _ => Err(EsError::bad(format!("{k} must be positive"))) };
        let size = positive("size", 5)?;
        let fuzzy = match o.get("fuzzy") { None | Some(Value::Null | Value::Bool(false)) => None, Some(Value::Bool(true)) => Some(Opts::new()), Some(Value::Object(f)) => { check(f, "fuzzy", &["fuzziness", "transpositions", "min_length", "prefix_length", "unicode_aware", "max_determinized_states"])?; limit(f)?; Some(f.clone()) } Some(v) => return Err(EsError::parse(format!("[fuzzy] in [completion] can't be {v}"))) };
        let mut flags = Flags::ALL;
        if let Some(r) = o.get("regex") {
            let r = r.as_object().ok_or_else(|| EsError::parse("[regex] in [completion] must be an object"))?;
            check(r, "regex", &["flags", "max_determinized_states"])?;
            limit(r)?;
            if let Some(f) = r.get("flags") { flags = Flags::parse(f.as_str().ok_or_else(|| EsError::parse("[flags] must be text"))?)? }
        }
        Ok(Complete { field, analyzer: o.get("analyzer").map(|a| a.as_str().map(str::to_string).ok_or_else(|| EsError::parse("[analyzer] must be a name"))).transpose()?, size: positive("shard_size", size)?.min(size), unique: yes(o, "skip_duplicates", false)?, fuzzy, flags })
    }

    fn look(&self, ctx: &Ctx, f: &FieldDef, text: &str, regex: bool) -> Res<Option<Look>> {
        for (c, name) in [(NEXT, "unit separator character U+001F"), ('\u{1e}', "HOLE character U+001E")] { if text.contains(c) { return Err(EsError::bad(format!("Term text cannot contain {name}; this character is reserved"))) } }
        if regex {
            if text.is_empty() { return Ok(None) }
            return Ok(Some(Look::Like(regex::Regex::new(&format!("^(?:{})", translate(text, self.flags, false)?)).map_err(|e| EsError::parse(format!("[regex] in [completion] can't be used: {e}")))?)));
        }
        let Type::Completion { search_analyzer, spaces, gaps, .. } = &f.ty else { unreachable!("checked before") };
        let analyzers = &ctx.mapping.analyzers;
        // Elasticsearch looks up [analyzer], and then uses the field's own.
        if let Some(a) = &self.analyzer && analyzers.get(a).is_err() { return Err(EsError::bad(format!("analyzer [{a}] doesn't exists"))) }
        let Some(start) = form(analyzers, search_analyzer, *spaces, *gaps, text)?.filter(|s| !s.is_empty()) else { return Ok(None) };
        let Some(o) = &self.fuzzy else { return Ok(Some(Look::Start(start))) };
        let not_negative = |k: &str, d: usize| number(o, k, d as f64).and_then(|n| if n >= 0.0 { Ok(n as usize) } else { Err(EsError::parse(format!("[fuzzy] failed to parse field [{k}]"))) });
        let edits = match o.get("fuzziness") {
            None => 1,
            // How long the text is makes no difference here: it's as if it always had five letters.
            Some(Value::String(s)) if s.to_uppercase().starts_with("AUTO") => match s[4..].strip_prefix(':').map(|r| r.split_once(',').and_then(|(a, b)| Some((a.trim().parse::<usize>().ok()?, b.trim().parse::<usize>().ok()?)))) { None if s.len() == 4 => 1, Some(Some((low, high))) if low <= high => if 5 < low { 0 } else if 5 < high { 1 } else { 2 }, _ => return Err(EsError::parse(format!("[fuzziness] can't be [{s}]"))) },
            Some(_) => match number(o, "fuzziness", 1.0)? as i64 { n @ 0..=2 => n as usize, n => return Err(EsError::parse(format!("[fuzziness] must be 0, 1, 2 or AUTO, got [{n}]"))) },
        };
        let by_char = yes(o, "unicode_aware", false)?;
        let letters: Vec<u32> = if by_char { start.chars().map(u32::from).collect() } else { start.bytes().map(u32::from).collect() };
        let exact = not_negative("prefix_length", 1)?;
        Ok(Some(Look::Near(Near { whole: letters.len() <= exact || letters.len() < not_negative("min_length", 3)?, exact, edits, swaps: yes(o, "transpositions", true)?, by_char, letters })))
    }

    /// The best records, each with the best of its inputs that start like the text.
    pub fn find(&self, ctx: &Ctx, text: &str, regex: bool) -> Res<Vec<Found>> {
        let f = ctx.mapping.field(&self.field).ok_or_else(|| EsError::bad(format!("no mapping found for field [{}]", self.field)))?;
        if !matches!(f.ty, Type::Completion { .. }) { return Err(EsError::bad(format!("Field [{}] is not a completion suggest field", self.field))) }
        let Some(look) = self.look(ctx, &f, text, regex)? else { return Ok(vec![]) };
        let mut room = self.size.saturating_mul(2).max(100);
        loop {
            let (best, more) = self.best(ctx, &f, &look, room)?;
            let out = self.records(ctx, &f, best)?;
            // Those of deleted records don't count, nor another one of the same record.
            if out.len() >= self.size || !more { return Ok(out) }
            room = room.saturating_mul(8);
        }
    }

    /// The inputs that score highest, and whether there are more.
    fn best(&self, ctx: &Ctx, f: &FieldDef, look: &Look, room: usize) -> Res<(BTreeMap<(Reverse<u32>, String), Alike>, bool)> {
        let field = ctx.slot(f)?;
        let start = match look { Look::Start(s) => s.clone().into_bytes(), Look::Near(n) => { let n = &n.letters[..if n.whole { n.letters.len() } else { n.exact }]; if let Look::Near(Near { by_char: true, .. }) = look { n.iter().filter_map(|c| char::from_u32(*c)).collect::<String>().into_bytes() } else { n.iter().map(|b| *b as u8).collect() } } Look::Like(_) => vec![] };
        let (mut best, mut more): (BTreeMap<(Reverse<u32>, String), Alike>, bool) = Default::default();
        for (n, seg) in ctx.searcher.segment_readers().iter().enumerate() {
            let inverted = seg.inverted_index(field)?;
            let mut inputs = inverted.terms().range().ge(&start).into_stream()?;
            // Neighbours start alike, so most of the time it's known already.
            let (mut last, mut known) = (String::new(), None);
            while inputs.advance() {
                if !inputs.key().starts_with(&start) { break }
                let mut parts = std::str::from_utf8(inputs.key()).map_err(EsError::internal)?.splitn(4, '\0');
                let (Some(form), Some(weight), Some(place), Some(input)) = (parts.next(), parts.next(), parts.next(), parts.next()) else { return Err(EsError::internal("an unreadable input in a completion field")) };
                let boost = match look {
                    Look::Start(_) => 0,
                    Look::Near(near) => {
                        if last.is_empty() || !form.starts_with(&last) {
                            let (found, length) = near.check(form);
                            known = found;
                            last = if length <= form.len() && form.is_char_boundary(length) { form[..length].into() } else { String::new() };
                        }
                        let Some(b) = known else { continue };
                        b
                    }
                    // Lucene looks at bytes, and there are two more of them after each input.
                    Look::Like(re) => { if last != form { last = form.into(); known = re.is_match(&form.bytes().map(char::from).chain(['\0'; 2]).collect::<String>()).then_some(0); } if known.is_none() { continue } 0 }
                };
                let weight = weight.parse::<u32>().map_err(EsError::internal)? as f32;
                let score = if boost == 0 { weight } else if weight == 0.0 { boost as f32 } else { weight * boost as f32 };
                let key = Reverse(score.to_bits());
                if best.len() == room && let Some(((k, w), _)) = best.last_key_value() && (key, form) > (*k, w.as_str()) { more = true; continue }
                best.entry((key, form.to_string())).or_default().push((n, inputs.value().clone(), place.parse().map_err(EsError::internal)?, input.into()));
                if best.len() > room { best.pop_last(); more = true }
            }
        }
        Ok((best, more))
    }

    /// The records that these inputs are from.
    fn records(&self, ctx: &Ctx, f: &FieldDef, best: BTreeMap<(Reverse<u32>, String), Alike>) -> Res<Vec<Found>> {
        let field = ctx.slot(f)?;
        let (mut out, mut seen, mut texts) = (vec![], HashSet::new(), HashSet::new());
        for ((Reverse(score), _), inputs) in best {
            if out.len() == self.size { break }
            // The first records of each input, in the order they were written. The same text twice is of use only once.
            let mut found = vec![];
            for (i, (segment, info, place, _)) in inputs.iter().enumerate() {
                let seg = ctx.searcher.segment_reader(*segment as u32);
                let numbers = seg.fast_fields().u64(crate::mapping::SEQ)?;
                let room = if self.unique { 1 } else { self.size + seen.len() };
                let mut first: BinaryHeap<(u64, usize, usize, DocAddress)> = BinaryHeap::new();
                let mut postings = seg.inverted_index(field)?.read_postings_from_terminfo(info, IndexRecordOption::Basic)?;
                while postings.doc() != TERMINATED {
                    let doc = postings.doc();
                    if !seg.is_deleted(doc) {
                        let seq = numbers.first(doc).unwrap_or(0);
                        if first.len() < room || first.peek().is_some_and(|f| seq < f.0) { first.push((seq, *place, i, DocAddress::new(*segment as u32, doc))); if first.len() > room { first.pop(); } }
                    }
                    postings.advance();
                }
                found.extend(first);
            }
            found.sort();
            for (seq, _, i, at) in found {
                if out.len() == self.size { break }
                let text = &inputs[i].3;
                if self.unique && !texts.insert(text.clone()) || !seen.insert(at) { continue }
                out.push(Found { text: text.clone(), score: f32::from_bits(score), at, seq });
            }
        }
        out.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.text.encode_utf16().cmp(b.text.encode_utf16())).then(a.seq.cmp(&b.seq)));
        Ok(out)
    }
}

/// A hit as one of the options.
pub fn option(found: &Found, hit: Value) -> Value {
    let mut out = json!({"text": found.text});
    if let (Some(out), Value::Object(hit)) = (out.as_object_mut(), hit) { for (k, v) in hit { let id = k == "_id"; out.insert(k, v); if id { out.insert("_score".into(), single(found.score)); } } }
    out["_score"] = single(found.score);
    out
}
