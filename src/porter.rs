//! The original Porter stemmer, which Elasticsearch's `english` analyzer uses. (Tantivy ships the later Porter 2,
//! which gives different stems: "generalizations" is "gener" here and "general" there.)

/// Suffixes replaced when what's left has a vowel-consonant sequence. The first that fits decides.
const STEP3: [(&str, &str); 21] = [
    ("ational", "ate"), ("tional", "tion"), ("enci", "ence"), ("anci", "ance"), ("izer", "ize"), ("bli", "ble"), ("alli", "al"), ("entli", "ent"), ("eli", "e"), ("ousli", "ous"),
    ("ization", "ize"), ("ation", "ate"), ("ator", "ate"), ("alism", "al"), ("iveness", "ive"), ("fulness", "ful"), ("ousness", "ous"), ("aliti", "al"), ("iviti", "ive"), ("biliti", "ble"), ("logi", "log"),
];
const STEP4: [(&str, &str); 7] = [("icate", "ic"), ("ative", ""), ("alize", "al"), ("iciti", "ic"), ("ical", "ic"), ("ful", ""), ("ness", "")];
/// Removed when what's left has at least two such sequences.
const STEP5: [&str; 19] = ["al", "ance", "ence", "er", "ic", "able", "ible", "ant", "ement", "ment", "ent", "ion", "ou", "ism", "ate", "iti", "ous", "ive", "ize"];

struct Word(Vec<char>);
impl Word {
    fn consonant(&self, i: usize) -> bool { match self.0[i] { 'a' | 'e' | 'i' | 'o' | 'u' => false, 'y' => i == 0 || !self.consonant(i - 1), _ => true } }
    /// How many vowel-consonant sequences the first `len` letters have.
    fn measure(&self, len: usize) -> usize { (1..len).filter(|i| self.consonant(*i) && !self.consonant(i - 1)).count() }
    fn has_vowel(&self, len: usize) -> bool { (0..len).any(|i| !self.consonant(i)) }
    fn ends_double(&self) -> bool { let n = self.0.len(); n >= 2 && self.0[n - 1] == self.0[n - 2] && self.consonant(n - 1) }
    /// Consonant, vowel, consonant (not w, x or y), as in "hop".
    fn short(&self, len: usize) -> bool { len >= 3 && self.consonant(len - 1) && !self.consonant(len - 2) && self.consonant(len - 3) && !matches!(self.0[len - 1], 'w' | 'x' | 'y') }
    /// The length left without this ending.
    fn ends(&self, s: &str) -> Option<usize> {
        let at = self.0.len().checked_sub(s.len())?;
        self.0[at..].iter().copied().eq(s.chars()).then_some(at)
    }
    fn set(&mut self, at: usize, s: &str) { self.0.truncate(at); self.0.extend(s.chars()) }
    fn replace_first(&mut self, table: &[(&str, &str)]) {
        if let Some((at, to)) = table.iter().find_map(|(from, to)| Some((self.ends(from)?, to))) && self.measure(at) > 0 { self.set(at, to) }
    }
}

pub fn stem(word: &str) -> String {
    let mut w = Word(word.chars().collect());
    if w.0.len() <= 2 { return word.into() }
    // Plurals, -ed and -ing.
    if w.ends("s").is_some() {
        if let Some(at) = w.ends("sses") { w.set(at, "ss") } else if let Some(at) = w.ends("ies") { w.set(at, "i") } else if w.ends("ss").is_none() { w.0.pop(); }
    }
    if let Some(at) = w.ends("eed") { if w.measure(at) > 0 { w.0.pop(); } }
    else if let Some(at) = w.ends("ed").or_else(|| w.ends("ing")).filter(|at| w.has_vowel(*at)) {
        w.0.truncate(at);
        if w.ends("at").or_else(|| w.ends("bl")).or_else(|| w.ends("iz")).is_some() { w.0.push('e') }
        else if w.ends_double() { if !matches!(w.0.last(), Some('l' | 's' | 'z')) { w.0.pop(); } }
        else if w.measure(at) == 1 && w.short(at) { w.0.push('e') }
    }
    if let Some(at) = w.ends("y").filter(|at| w.has_vowel(*at)) { w.set(at, "i") }
    w.replace_first(&STEP3);
    w.replace_first(&STEP4);
    let last = STEP5.iter().find_map(|s| { let at = w.ends(s)?; (*s != "ion" || at > 0 && matches!(w.0[at - 1], 's' | 't')).then_some(at) });
    if let Some(at) = last && w.measure(at) > 1 { w.0.truncate(at) }
    // A final e, and -ll.
    let n = w.0.len();
    let m = w.measure(n);
    if w.ends("e").is_some() && (m > 1 || m == 1 && !w.short(n - 1)) { w.0.pop(); }
    if w.ends("ll").is_some() && m > 1 { w.0.pop(); }
    w.0.into_iter().collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn stems_like_elasticsearch() {
        for (word, want) in [("generalizations", "gener"), ("running", "run"), ("runner", "runner"), ("studies", "studi"), ("flies", "fli"), ("hopping", "hop"), ("hoping", "hope"), ("agreed", "agre"), ("feed", "feed"), ("relational", "relat"),
            ("sky", "sky"), ("happy", "happi"), ("adoption", "adopt"), ("controlling", "control"), ("falling", "fall"), ("ies", "i"), ("is", "is"), ("s", "s"), ("caresses", "caress"), ("café", "café"), ("ing", "ing")] {
            assert_eq!(super::stem(word), want, "{word}");
        }
    }
}
