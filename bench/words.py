"""Made-up text from real English words, with common and rare ones as in real text."""
import itertools

# Known words the searches use, placed at different frequencies.
KNOWN = {40: 'wireless', 90: 'keyboard', 150: 'bluetooth', 220: 'stainless', 300: 'ergonomic',
         450: 'headphones', 700: 'waterproof', 1200: 'mechanical', 2500: 'telescope', 6000: 'accordion'}

def vocabulary(rnd):
    """60,000 words, most common first, and the running total of how often each is used: a Zipf-like curve."""
    # Real English words, so stemming, typos and prefixes behave realistically.
    words = [w.strip().lower() for w in open('/usr/share/dict/words') if 3 <= len(w.strip()) <= 11 and w.strip().isalpha()]
    words = sorted(set(words)); rnd.shuffle(words)
    words = [w for w in words if w not in set(KNOWN.values())][:60000]
    for pos, w in sorted(KNOWN.items()): words.insert(pos, w)
    return words, list(itertools.accumulate(1.0 / (i + 10) ** 0.95 for i in range(len(words))))
