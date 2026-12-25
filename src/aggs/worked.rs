//! Values that a script works out, for the records that are counted: from the whole record, or from each value of a field.
use super::values::{Col, Fields, One, Scale, Vals, Wanted};
use super::{Agg, Level, record_of};
use crate::columns::{Nums, Words};
use crate::dates;
use crate::error::{EsError, Res, token};
use crate::mapping::{FieldDef, Kind, Precision, Type};
use crate::numbers::java_number;
use crate::painless::{Obj, Run, V, Time};
use crate::scripts::{Context, Runner, Script, records::Records};
use serde_json::Value;
use std::rc::Rc;
use std::sync::Arc;
use tantivy::columnar::{ColumnType, ColumnarReader, ColumnarWriter, DynamicColumn};

/// What a script's values are taken for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum As { Text, Whole, Fraction }
/// `of` has the field in each index whose values it's given, one at a time.
pub struct Worked { script: Script, key: String, gives: As, of: Option<Fields> }
impl Worked {
    /// The numbers of a field are always fractions, once a script has been over them.
    pub fn fractions(&self) -> bool { self.of.is_some() && self.gives == As::Fraction }
}

/// The aggregations that take a script's values for words, unless the request says what they are.
const WORDS: [&str; 8] = ["terms", "rare_terms", "multi_terms", "value_count", "cardinality", "missing", "string_stats", "diversified_sampler"];
const DATES: [&str; 3] = ["date_histogram", "auto_date_histogram", "date_range"];
/// Those that look at whole numbers, if that's what they are.
const WHOLE: [&str; 9] = ["terms", "rare_terms", "multi_terms", "value_count", "cardinality", "missing", "diversified_sampler", "date_histogram", "auto_date_histogram"];

pub fn words() -> Type { Type::Keyword { ignore_above: usize::MAX, normalizer: None, wildcard: false } }
/// All the values, if it's a list of them.
fn list(v: &V) -> Option<Run<Vec<V>>> { match v { V::List(_) | V::Set(_) => Some(v.items()), V::Obj(o) if let Obj::Thing(t) = &**o => t.items(), _ => None } }
/// What counts as a number: dates and booleans too.
enum Num { Whole(i64), Fraction(f64) }
fn numeric(v: &V) -> Option<Num> {
    Some(match v {
        V::Bool(b) => Num::Whole(i64::from(*b)),
        V::Float(_) | V::Double(_) => Num::Fraction(v.double().ok()?),
        v if v.is_number() => Num::Whole(v.long().ok()?),
        V::Obj(o) => match &**o { Obj::Time(Time::Zoned(z)) => Num::Whole(z.millis()), Obj::Big(n) => Num::Fraction(*n as f64), _ => return None },
        _ => return None,
    })
}

/// A column made here, of what's been worked out for some records of a segment. They come in order.
pub struct Making { all: ColumnarWriter, gives: As, any: bool }
const NAME: &str = "v";
impl Making {
    pub fn new(gives: As) -> Self {
        let mut all = ColumnarWriter::default();
        match gives { As::Text => {} As::Whole => all.record_column_type(NAME, ColumnType::I64, false), As::Fraction => all.record_column_type(NAME, ColumnType::F64, false) }
        Making { all, gives, any: false }
    }
    pub fn text(&mut self, d: u32, v: &str) { self.any = true; self.all.record_str(d, NAME, v) }
    pub fn whole(&mut self, d: u32, v: i64) { self.any = true; self.all.record_numerical(d, NAME, v) }
    pub fn fraction(&mut self, d: u32, v: f64) { self.any = true; self.all.record_numerical(d, NAME, v) }
    /// `size` is how many records the segment has.
    pub fn done(mut self, size: u32) -> Res<Col> {
        if !self.any { return Ok(Col::Empty) }
        let mut bytes = vec![];
        self.all.serialize(size, &mut bytes)?;
        let open = ColumnarReader::open(bytes)?.read_columns(NAME)?.first().map(|c| c.open()).transpose()?;
        Ok(match (self.gives, open) {
            (As::Text, Some(DynamicColumn::Str(c))) => Col::Text(Words::made(c)),
            (As::Whole, Some(DynamicColumn::I64(c))) => Col::Int(Nums::new(c, None), Scale::PLAIN),
            (As::Fraction, Some(DynamicColumn::F64(c))) => Col::Float(Nums::new(c, None)),
            _ => return Err(EsError::internal("what a script worked out can't be read back")),
        })
    }
}

impl<'a> Agg<'a> {
    /// The part of an aggregation that has a script, checked without looking at any record.
    pub fn scripted(&self, body: &'a Value, script: &Value, missing: Option<Value>, of: Option<Fields>, ty: Option<Type>) -> Res<Wanted<'a>> {
        let kind = self.kind;
        if kind == "geo_centroid" { return Err(EsError::bad("value source of type [geopoint] is not supported by scripts")) }
        if !WORDS.contains(&kind) && !DATES.contains(&kind) && !["avg", "min", "max", "sum", "stats", "extended_stats", "percentiles", "percentile_ranks", "median_absolute_deviation", "boxplot", "weighted_avg", "rate", "histogram", "range"].contains(&kind) { return Err(EsError::unsupported(format!("[script] in the [{kind}] aggregation [{}]", self.name))) }
        if of.is_some() && ["weighted_avg", "multi_terms"].contains(&kind) { return Err(EsError::bad("[field] and [script] cannot both be configured.  Please specify one or the other.")) }
        if !matches!(script, Value::String(_) | Value::Object(_)) { return Err(EsError::new(400, "x_content_parse_exception", format!("[{kind}] script doesn't support values of type: {}", token(script)))) }
        let key = script.to_string();
        let known = self.over.scripts.borrow().get(&key).cloned();
        let script = match known { Some(s) => s, None => { let s = Script::parse(script, Context::Aggs)?; self.over.scripts.borrow_mut().insert(key.clone(), s.clone()); s } };
        let not = |what: &str| EsError::bad(format!("Script yielding [{what}] is not supported for aggregation [{kind}]")).alone();
        let wordy = WORDS.contains(&kind);
        if ty == Some(Type::Ip) { return Err(if wordy { EsError::unsupported(format!("scripts with [value_type] ip, in [{}]", self.name)) } else { not("ip") }) }
        let text = ty.as_ref().is_some_and(|t| *t == words());
        if text && !wordy { return Err(not("string")) }
        let n = self.over.ctxs.len();
        let Some(of) = of else {
            let ty = ty.unwrap_or_else(|| if wordy { words() } else if DATES.contains(&kind) { Type::Date(dates::default_formats()) } else { Type::Float(Precision::Double) });
            if kind == "string_stats" && ty != words() { return Err(not(FieldDef::unmapped("", ty).type_name())) }
            let gives = match &ty { t if *t == words() => As::Text, Type::Float(_) => As::Fraction, _ if WHOLE.contains(&kind) => As::Whole, _ => As::Fraction };
            return Ok(Wanted { body, fields: vec![Some(Arc::new(FieldDef::unmapped("", ty))); n], missing, words: wordy, worked: Some(Worked { script, key, gives, of: None }) })
        };
        let mut gives = None;
        let mut each = of.iter();
        let fields = self.over.each(|_| each.next().and_then(Option::as_ref).map(|f| {
            let (as_, ty) = match (f.kind(), &f.ty) {
                (_, Type::Ip | Type::Unsigned | Type::DateNanos(_) | Type::Range(_) | Type::Binary) => return Err(EsError::unsupported(format!("[script] on [{}], of type [{}]", f.path, f.type_name()))),
                (Kind::Keyword, _) if !wordy => return Err(not("unknown type")),
                (Kind::Keyword, _) if ty.as_ref().is_some_and(|t| *t != words()) => return Err(EsError::unsupported(format!("[script] with a [value_type] on [{}], which has words", f.path))),
                (Kind::Keyword, _) => (As::Text, words()),
                (Kind::Int | Kind::Float, Type::Int { .. } | Type::Float(_)) if text => (As::Text, words()),
                (Kind::Int | Kind::Float, Type::Int { .. } | Type::Float(_)) => (As::Fraction, Type::Float(Precision::Double)),
                (_, Type::Date(_) | Type::Bool) if !text => (As::Fraction, f.ty.clone()),
                _ if matches!(f.ty, Type::Point { .. }) && !["value_count", "cardinality", "missing"].contains(&kind) => return Err(not("unknown type")),
                _ => return Err(EsError::unsupported(format!("[script] on [{}], of type [{}]", f.path, f.type_name()))),
            };
            if gives.is_some_and(|g| g != as_) { return Err(EsError::unsupported(format!("[script] in [{}], whose field has words in one index and numbers in another", self.name))) }
            gives = Some(as_);
            Ok(Arc::new(FieldDef::unmapped(&f.path, ty)))
        }).transpose())?;
        Ok(Wanted { body, fields, missing, words: wordy, worked: gives.map(|gives| Worked { script, key, gives, of: Some(of) }) })
    }

    /// The values for the records of this aggregation, in every segment. The others have none.
    pub fn worked_out(&self, w: &Worked, wanted: &Wanted) -> Res<Vec<Rc<Col>>> {
        let given = match &w.of { None => None, Some(f) => Some(self.columns(&Wanted { body: wanted.body, fields: f.clone(), missing: None, words: false, worked: None })?) };
        let mut out = vec![];
        for (c, span) in self.over.of.iter().zip(&self.over.spans) {
            let mut scores: Vec<Vec<f32>> = vec![vec![]; span.len()];
            if w.script.scored() { crate::search::each_score(c, &self.docs[span.clone()], self.level, span.start, self.whole, |s, _, score| scores[s - span.start].push(score))? }
            for (n, scores) in scores.into_iter().enumerate() {
                let s = span.start + n;
                let docs = &self.docs[s];
                if docs.len() == 0 { out.push(Rc::new(Col::Empty)); continue }
                let key = (w.key.clone(), s, self.level.path().map(str::to_string));
                let known = self.over.runners.borrow().get(&key).cloned();
                let runner = known.unwrap_or_else(|| { let r = Rc::new(Runner::new(&w.script, Some(Records::new(c.ctx.index, c.ctx.mapping, c.ctx.searcher, n as u32, self.level.path())))); self.over.runners.borrow_mut().insert(key, r.clone()); r });
                let mut col = Making::new(w.gives);
                let (mut d, mut own) = (0, Own::default());
                for (i, o) in docs.iter().enumerate() {
                    let object = match self.level { Level::Records => { d = o; 0 } Level::Objects { first, .. } => { d = record_of(&first[s], o, d); i64::from(o - first[s][d as usize]) } };
                    let score = f64::from(scores.get(i).copied().unwrap_or(0.0));
                    match &given {
                        None => own.add(w.gives, &runner.on(d, object, score, &[V::Null])?)?,
                        Some(given) => { let mut each = |v: V| { let made = runner.on(d, object, score, &[v])?; own.add_one(w.gives, &made) }; self.given(&given[s], o, w, &mut each)? }
                    }
                    own.write(o, &mut col);
                }
                out.push(Rc::new(col.done(docs.most())?));
            }
        }
        Ok(out)
    }
    /// Each value of a record's field, as a script gets it.
    fn given(&self, from: &Vals, o: u32, w: &Worked, each: &mut impl FnMut(V) -> Res<()>) -> Res<()> {
        let (text, counting) = (w.gives == As::Text, self.kind == "value_count");
        match &*from.col {
            Col::Text(c) => for t in c.of(o) { each(V::text(&c.text(t)?))? },
            Col::Int(c, scale) => for v in c.of(o) { each(if text { V::text(&scale.of(v).to_string()) } else if counting { V::Long(scale.of(v)) } else { V::Double(scale.float(v)) })? },
            Col::Float(c) => for v in c.of(o) { each(if text { V::text(&java_number(v)) } else if counting { V::Long(v as i64) } else { V::Double(v) })? },
            Col::Same(v) => each(match v { One::Text(t) => V::text(t), v => V::Double(v.as_f64()) })?,
            Col::Spans(_) | Col::Empty => {}
        }
        Ok(())
    }
}

/// The values of one record, which are put in order as Elasticsearch does.
#[derive(Default)]
struct Own { text: Vec<String>, whole: Vec<i64>, fractions: Vec<f64> }
impl Own {
    /// What a script made of a record: nothing, a value or a list of them.
    fn add(&mut self, gives: As, v: &V) -> Res<()> {
        let all = match (v, list(v)) { (V::Null, _) => return Ok(()), (_, Some(all)) => all.map_err(|t| EsError::bad(t.why).alone())?, _ => vec![v.clone()] };
        for v in all {
            match (gives, numeric(&v)) {
                (As::Text, _) => self.text.push(if matches!(v, V::Null) { String::new() } else { v.to_string() }),
                (_, None) => return Err(EsError::bad(format!("Unsupported script value [{v}], expected a number, date, or boolean")).alone()),
                (As::Whole, Some(n)) => self.whole.push(match n { Num::Whole(n) => n, Num::Fraction(f) => f as i64 }),
                (As::Fraction, Some(n)) => self.fractions.push(match n { Num::Whole(n) => n as f64, Num::Fraction(f) => f }),
            }
        }
        Ok(())
    }
    /// What it made of one value of a field, which has to be one again.
    fn add_one(&mut self, gives: As, v: &V) -> Res<()> {
        match gives {
            As::Text => if !matches!(v, V::Null) { self.text.push(v.to_string()) },
            _ if matches!(v, V::Null) => return Err(EsError::new(500, "null_pointer_exception", "Cannot invoke \"java.lang.Number.doubleValue()\" because the return value of \"org.elasticsearch.script.AggregationScript.execute()\" is null").alone()),
            _ => match numeric(v).filter(|_| !matches!(v, V::Bool(_)) && !matches!(v, V::Obj(o) if matches!(**o, Obj::Time(_)))) {
                Some(n) => self.fractions.push(match n { Num::Whole(n) => n as f64, Num::Fraction(f) => f }),
                None => return Err(EsError::new(500, "class_cast_exception", format!("class {} cannot be cast to class java.lang.Number", v.class())).alone()),
            },
        }
        Ok(())
    }
    fn write(&mut self, d: u32, to: &mut Making) {
        self.text.sort_unstable(); self.whole.sort_unstable(); self.fractions.sort_by(f64::total_cmp);
        for t in self.text.drain(..) { to.text(d, &t) }
        for n in self.whole.drain(..) { to.whole(d, n) }
        for f in self.fractions.drain(..) { to.fraction(d, f) }
    }
}
