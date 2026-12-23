#!/usr/bin/env python3
"""Generate 1M product-catalogue records (deterministic). Words follow a Zipf-like curve."""
import json, random, sys, itertools, bisect, datetime as dt

N = int(sys.argv[1]); OUT = sys.argv[2]
rnd = random.Random(42)

# Real English words, so stemming, typos and prefixes behave realistically.
words = [w.strip().lower() for w in open('/usr/share/dict/words') if 3 <= len(w.strip()) <= 11 and w.strip().isalpha()]
words = sorted(set(words)); rnd.shuffle(words)
# Known terms the test queries use, placed at different frequencies.
SEED = {40: 'wireless', 90: 'keyboard', 150: 'bluetooth', 220: 'stainless', 300: 'ergonomic',
        450: 'headphones', 700: 'waterproof', 1200: 'mechanical', 2500: 'telescope', 6000: 'accordion'}
words = [w for w in words if w not in set(SEED.values())][:60000]
for pos, w in sorted(SEED.items()): words.insert(pos, w)
cum = list(itertools.accumulate(1.0 / (i + 10) ** 0.95 for i in range(len(words))))
total = cum[-1]
def pick(k): return [words[bisect.bisect_left(cum, rnd.random() * total)] for _ in range(k)]

BRANDS = [w.capitalize() for w in rnd.sample(words[5000:], 2000)]
CATS = ['Electronics', 'Kitchen', 'Garden', 'Toys', 'Books', 'Clothing', 'Sports', 'Automotive', 'Music',
        'Office', 'Health', 'Beauty', 'Pets', 'Grocery', 'Tools', 'Outdoors', 'Baby', 'Furniture', 'Jewelry', 'Games']
TAGS = rnd.sample(words[200:5000], 300)
START = dt.datetime(2020, 1, 1)
with open(OUT, 'w') as f:
    for i in range(1, N + 1):
        doc = {
            'id': str(i),
            'title': ' '.join(pick(rnd.randint(3, 8))).capitalize(),
            'description': ' '.join(pick(rnd.randint(15, 40))).capitalize() + '.',
            'brand': rnd.choice(BRANDS),
            'category': CATS[min(int(rnd.expovariate(0.18)), 19)],
            'tags': rnd.sample(TAGS, rnd.randint(1, 4)),
            'price': round(rnd.lognormvariate(3.4, 0.9), 2),
            'rating': round(rnd.uniform(1, 5), 1),
            'in_stock': rnd.random() < 0.8,
            'created_at': (START + dt.timedelta(minutes=rnd.randint(0, 3_400_000))).strftime('%Y-%m-%dT%H:%M:%SZ'),
        }
        f.write(json.dumps(doc, separators=(',', ':')) + '\n')
