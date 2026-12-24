//! Lucene's priority queue. Between equals, its way of keeping things in order decides which one comes first, and that
//! can show in the answer.

/// The least one is first. `less` says which of two that is.
pub struct Heap<T, F: Fn(&T, &T) -> bool> { pub items: Vec<T>, less: F }
impl<T, F: Fn(&T, &T) -> bool> Heap<T, F> {
    pub fn new(less: F) -> Self { Heap { items: vec![], less } }
    pub fn push(&mut self, x: T) {
        self.items.push(x);
        let mut i = self.items.len();
        while i > 1 && (self.less)(&self.items[i - 1], &self.items[i / 2 - 1]) { self.items.swap(i - 1, i / 2 - 1); i /= 2 }
    }
    pub fn first(&self) -> Option<&T> { self.items.first() }
    /// Put the first one where it belongs, after a change to it.
    pub fn sink(&mut self) {
        let (mut i, n) = (1, self.items.len());
        loop {
            let mut j = i * 2;
            if j < n && (self.less)(&self.items[j], &self.items[j - 1]) { j += 1 }
            if j > n || !(self.less)(&self.items[j - 1], &self.items[i - 1]) { return }
            self.items.swap(i - 1, j - 1);
            i = j;
        }
    }
    pub fn pop(&mut self) -> Option<T> {
        if self.items.is_empty() { return None }
        let first = self.items.swap_remove(0);
        self.sink();
        Some(first)
    }
}
