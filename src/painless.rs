//! Painless, the language of Elasticsearch's scripts: the part of it that scripts use most. It looks like Java, and what
//! it does with numbers, text, lists and maps is what Java does. What isn't here is an error when the script is read, or
//! when it gets there.
mod changes;
mod library;
pub mod limits;
mod lower;
mod methods;
mod read;
mod run;
mod time;
pub use time::{no_offset, region};
mod value;
pub use changes::{Going, Metadata, Rules};
pub use lower::{Given, Program, program};
pub use library::{Ip, java_double, java_float, java_hex, java_int, java_long};
pub use run::{Host, Machine, cast};
pub use time::{Time, moment};
pub use value::{Dict, List, Obj, Order, Run, Thing, Thrown, V, argument, compare, nothing, thrown, unsupported};

/// A type as a script declares it.
#[derive(Clone, Debug, PartialEq)]
pub enum Ty { Def, Void, Bool, Byte, Short, Char, Int, Long, Float, Double, Class(&'static str), Array(Box<Ty>) }
impl Ty {
    fn simple(name: &str) -> Option<Ty> { Some(match name { "def" => Ty::Def, "void" => Ty::Void, "boolean" => Ty::Bool, "byte" => Ty::Byte, "short" => Ty::Short, "char" => Ty::Char, "int" => Ty::Int, "long" => Ty::Long, "float" => Ty::Float, "double" => Ty::Double, _ => return None }) }
    /// As errors have it.
    pub fn name(&self) -> String {
        match self { Ty::Def => "def".into(), Ty::Void => "void".into(), Ty::Bool => "boolean".into(), Ty::Byte => "byte".into(), Ty::Short => "short".into(), Ty::Char => "char".into(), Ty::Int => "int".into(), Ty::Long => "long".into(), Ty::Float => "float".into(), Ty::Double => "double".into(), Ty::Class(c) => full_name(c), Ty::Array(t) => format!("{}[]", t.name()) }
    }
    /// As Java writes the class of an array.
    fn code(&self) -> String {
        match self { Ty::Def => "Ljava.lang.Object;".into(), Ty::Void => "V".into(), Ty::Bool => "Z".into(), Ty::Byte => "B".into(), Ty::Short => "S".into(), Ty::Char => "C".into(), Ty::Int => "I".into(), Ty::Long => "J".into(), Ty::Float => "F".into(), Ty::Double => "D".into(), Ty::Class(c) => format!("L{};", full_name(c)), Ty::Array(t) => format!("[{}", t.code()) }
    }
    /// How wide a number of this type is, to tell what two of them are calculated with.
    fn width(&self) -> Option<u8> { Some(match self { Ty::Byte | Ty::Short | Ty::Char | Ty::Int => 0, Ty::Long => 1, Ty::Float => 2, Ty::Double => 3, _ => return None }) }
    fn wide(w: u8) -> Ty { match w { 0 => Ty::Int, 1 => Ty::Long, 2 => Ty::Float, _ => Ty::Double } }
}

/// The classes that scripts can name, with where they are. Those in the last lines are Elasticsearch's own.
const CLASSES: [(&str, &str); 111] = [
    ("java.lang", "Object"), ("java.lang", "String"), ("java.lang", "CharSequence"), ("java.lang", "StringBuilder"), ("java.lang", "StringBuffer"), ("java.lang", "Math"), ("java.lang", "StrictMath"), ("java.lang", "Number"), ("java.lang", "Integer"), ("java.lang", "Long"),
    ("java.lang", "Double"), ("java.lang", "Float"), ("java.lang", "Short"), ("java.lang", "Byte"), ("java.lang", "Boolean"), ("java.lang", "Character"), ("java.lang", "Iterable"), ("java.lang", "Comparable"), ("java.lang", "System"), ("java.lang", "Enum"),
    ("java.lang", "Exception"), ("java.lang", "RuntimeException"), ("java.lang", "IllegalArgumentException"), ("java.lang", "IllegalStateException"), ("java.lang", "ArithmeticException"), ("java.lang", "ClassCastException"), ("java.lang", "NullPointerException"),
    ("java.lang", "NumberFormatException"), ("java.lang", "IndexOutOfBoundsException"), ("java.lang", "ArrayIndexOutOfBoundsException"), ("java.lang", "StringIndexOutOfBoundsException"), ("java.lang", "UnsupportedOperationException"), ("java.lang", "NegativeArraySizeException"),
    ("java.math", "BigInteger"), ("java.util", "List"), ("java.util", "ArrayList"), ("java.util", "LinkedList"), ("java.util", "Collection"), ("java.util", "Collections"), ("java.util", "Arrays"), ("java.util", "Map"), ("java.util", "HashMap"), ("java.util", "LinkedHashMap"), ("java.util", "TreeMap"),
    ("java.util", "SortedMap"), ("java.util", "Map.Entry"), ("java.util", "Set"), ("java.util", "HashSet"), ("java.util", "LinkedHashSet"), ("java.util", "TreeSet"), ("java.util", "SortedSet"), ("java.util", "Iterator"), ("java.util", "ListIterator"), ("java.util", "Objects"), ("java.util", "Optional"),
    ("java.util", "OptionalInt"), ("java.util", "OptionalLong"), ("java.util", "OptionalDouble"), ("java.util", "Comparator"), ("java.util", "Locale"), ("java.util", "NoSuchElementException"), ("java.util", "ConcurrentModificationException"),
    ("java.util.regex", "Pattern"), ("java.util.regex", "Matcher"), ("java.util.stream", "Stream"), ("java.util.stream", "IntStream"), ("java.util.stream", "LongStream"), ("java.util.stream", "DoubleStream"), ("java.util.stream", "Collectors"),
    ("java.util.function", "Function"), ("java.util.function", "BiFunction"), ("java.util.function", "Predicate"), ("java.util.function", "BiPredicate"), ("java.util.function", "Supplier"), ("java.util.function", "Consumer"), ("java.util.function", "BiConsumer"), ("java.util.function", "UnaryOperator"), ("java.util.function", "BinaryOperator"),
    ("java.time", "ZonedDateTime"), ("java.time", "Instant"), ("java.time", "LocalDate"), ("java.time", "LocalDateTime"), ("java.time", "LocalTime"), ("java.time", "Duration"), ("java.time", "Period"), ("java.time", "ZoneId"), ("java.time", "ZoneOffset"), ("java.time", "DayOfWeek"), ("java.time", "Month"), ("java.time", "DateTimeException"),
    ("java.time.format", "DateTimeFormatter"), ("java.time.format", "TextStyle"), ("java.time.format", "DateTimeParseException"), ("java.time.temporal", "ChronoUnit"), ("java.time.temporal", "ChronoField"), ("java.time.temporal", "TemporalAdjusters"), ("java.time.temporal", "Temporal"), ("java.time.temporal", "TemporalAccessor"), ("java.time.temporal", "IsoFields"), ("java.time.chrono", "ChronoZonedDateTime"),
    ("org.elasticsearch.common.geo", "GeoPoint"), ("org.elasticsearch.script.field", "IPAddress"), ("org.elasticsearch.painless.api", "CIDR"), ("org.elasticsearch.painless.api", "Debug"), ("org.elasticsearch.index.query", "IntervalFilterScript.Interval"), ("org.elasticsearch.analysis.common", "AnalysisPredicateScript.Token"), ("org.elasticsearch.script", "Field"), ("org.elasticsearch.script", "Metadata"), ("org.elasticsearch.script.field.vectors", "DenseVector"), ("org.elasticsearch.search.aggregations.pipeline", "MovingFunctions"), ("org.elasticsearch.ingest.common", "Processors"),
];
/// The short name of a class that's written with or without where it is.
fn class_named(name: &str) -> Option<&'static str> { CLASSES.iter().find(|(at, c)| *c == name || name.strip_prefix(at).and_then(|r| r.strip_prefix('.')) == Some(c)).map(|c| c.1) }
fn full_name(class: &str) -> String { CLASSES.iter().find(|(_, c)| *c == class).map_or_else(|| class.into(), |(at, c)| format!("{at}.{}", c.replace('.', "$"))) }
/// What a class is as well, from the closest on.
fn also(class: &str) -> &'static [&'static str] {
    match class {
        "ArrayList" | "LinkedList" => &["List", "Collection", "Iterable"], "List" | "Set" => &["Collection", "Iterable"], "SortedSet" => &["Set", "Collection", "Iterable"], "Collection" => &["Iterable"], "ListIterator" => &["Iterator"], "SortedMap" => &["Map"], "Enum" => &["Comparable"], "HashMap" => &["Map"], "LinkedHashMap" => &["HashMap", "Map"], "TreeMap" => &["SortedMap", "Map"],
        "HashSet" => &["Set", "Collection", "Iterable"], "LinkedHashSet" => &["HashSet", "Set", "Collection", "Iterable"], "TreeSet" => &["SortedSet", "Set", "Collection", "Iterable"],
        "Integer" | "Long" | "Double" | "Float" | "Short" | "Byte" | "BigInteger" => &["Number", "Comparable"], "String" => &["CharSequence", "Comparable"], "StringBuilder" | "StringBuffer" => &["CharSequence", "Comparable"], "Boolean" | "Character" => &["Comparable"],
        "ZonedDateTime" => &["ChronoZonedDateTime", "Temporal", "TemporalAccessor", "Comparable"], "Instant" | "LocalDate" | "LocalDateTime" | "LocalTime" => &["Temporal", "TemporalAccessor", "Comparable"], "ZoneOffset" => &["ZoneId", "TemporalAccessor", "Comparable"], "DayOfWeek" | "Month" => &["Enum", "TemporalAccessor", "Comparable"], "ChronoUnit" | "ChronoField" | "TextStyle" => &["Enum", "Comparable"], "Duration" => &["Comparable"],
        "RuntimeException" => &["Exception"], "ScriptException" | "IllegalArgumentException" | "IllegalStateException" | "ArithmeticException" | "ClassCastException" | "NullPointerException" | "IndexOutOfBoundsException" | "UnsupportedOperationException" | "NoSuchElementException" | "ConcurrentModificationException" | "NegativeArraySizeException" | "DateTimeException" => &["RuntimeException", "Exception"],
        "NumberFormatException" => &["IllegalArgumentException", "RuntimeException", "Exception"], "ArrayIndexOutOfBoundsException" | "StringIndexOutOfBoundsException" => &["IndexOutOfBoundsException", "RuntimeException", "Exception"], "DateTimeParseException" => &["DateTimeException", "RuntimeException", "Exception"],
        "IntStream" | "LongStream" | "DoubleStream" | "Stream" => &[], _ => &[],
    }
}
/// What a script can read of these, by its name or with `get` before that. It can't change any of it.
fn readable(class: &str) -> Option<&'static [(&'static str, Ty)]> {
    const TEXT: Ty = Ty::Class("String");
    Some(match class {
        "IntervalFilterScript.Interval" => &[("start", Ty::Int), ("end", Ty::Int), ("gaps", Ty::Int)],
        "AnalysisPredicateScript.Token" => &[("term", Ty::Class("CharSequence")), ("position", Ty::Int), ("positionIncrement", Ty::Int), ("positionLength", Ty::Int), ("startOffset", Ty::Int), ("endOffset", Ty::Int), ("type", TEXT), ("keyword", Ty::Bool)],
        _ => return None,
    })
}
/// One of those.
pub struct Read { pub class: &'static str, pub all: Vec<(&'static str, V)> }
impl Thing for Read {
    fn class(&self) -> &'static str { self.class }
    fn get(&self, name: &str) -> Option<Run<V>> { self.all.iter().find(|(n, _)| *n == name).map(|(_, v)| Ok(v.clone())) }
    fn call(&self, name: &str, args: &[V]) -> Option<Run<V>> { let (name, []) = (name.strip_prefix("get").or_else(|| name.strip_prefix("is"))?, args) else { return None }; let mut c = name.chars(); self.get(&(c.next()?.to_lowercase().to_string() + c.as_str())) }
}
fn is_a(class: &str, of: &str) -> bool { let class = short(class); class == of || of == "Number" && class.ends_with(".LongAccessor") || of == "Object" || also(class).contains(&of) }
fn short(class: &str) -> &str { class_named(&class.replace('$', ".")).unwrap_or(class) }
