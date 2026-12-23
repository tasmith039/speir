#!/usr/bin/env python3
"""Ten searches, from simple to complex, on a small product catalogue.

    examples/run.py            load the products and run every search
    examples/run.py 7          only number 7
    examples/run.py --url http://localhost:9200 --password secret

The products go into an index called example-products, which is deleted and made again each time.
Each .json file is a complete request, so this works too, once the products are loaded:

    curl -H 'content-type: application/json' localhost:9200/example-products/_search -d @examples/07-preferences.json
"""
import argparse, base64, datetime as dt, json, pathlib, urllib.error, urllib.request

INDEX = 'example-products'
SEARCHES = {
    '01-all-words': 'Both words must be in the title',
    '02-typos': 'Finds "wireless keyboard" from "wirless keybord"',
    '03-as-you-type': 'Results while someone is still typing "wireless key..."',
    '04-filters-and-sort': 'Steel things for the kitchen, $10 to $60, in stock, cheapest first',
    '05-title-counts-more': 'Title and description, title first; "telescopes" also finds "telescope"',
    '06-phrase-without': 'The phrase "stainless steel", with one word allowed between, without plastic or toys',
    '07-preferences': 'Every keyboard, but in stock, well rated and recent ones rank higher',
    '08-endless-scrolling': 'Newest first, a page at a time: each page starts after the last result of the one before',
    '09-sidebar-with-counts': 'Kitchen is chosen, but the sidebar still counts the other categories',
    '10-monthly-report': 'Per month: prices, number of brands, top categories',
}
MAPPING = {'mappings': {'properties': {
    'id': {'type': 'keyword'}, 'title': {'type': 'text', 'fields': {'en': {'type': 'text', 'analyzer': 'english'}}}, 'description': {'type': 'text'},
    'brand': {'type': 'keyword'}, 'category': {'type': 'keyword'}, 'price': {'type': 'double'}, 'rating': {'type': 'double'}, 'in_stock': {'type': 'boolean'}, 'created_at': {'type': 'date'}}}}
# title, description, brand, category, price, rating, in stock, days since it was added
PRODUCTS = [
    ('Wireless Mechanical Keyboard', 'Compact bluetooth keyboard with a steel plate and quiet switches.', 'Keyforge', 'Electronics', 89.00, 4.6, True, 40),
    ('Wireless Keyboard and Mouse', 'Slim keyboard with a matching mouse and one USB receiver.', 'Deskly', 'Electronics', 39.99, 4.1, True, 500),
    ('Folding Wireless Keyboard', 'Fits in a pocket, for tablets and phones.', 'Deskly', 'Electronics', 45.00, 3.2, True, 900),
    ('Split Keyboard', 'Wired keyboard in two halves that keeps your wrists straight.', 'Keyforge', 'Electronics', 129.00, 4.4, False, 120),
    ('Piano Keyboard', 'Sixty-one keys, a stand and headphones.', 'Tonewell', 'Music', 149.00, 3.8, False, 800),
    ('Keyboard Wrist Rest', 'Memory foam for any wireless or wired keyboard.', 'Deskly', 'Office', 19.50, 3.9, True, 700),
    ('Wireless Keypad', 'Number pad with a stainless steel frame.', 'Keyforge', 'Electronics', 29.00, 4.0, True, 75),
    ('Wireless Headphones', 'Noise cancelling, with a stainless steel headband.', 'Tonewell', 'Electronics', 119.00, 4.5, True, 20),
    ('Water Bottle', 'Stainless steel, keeps drinks cold for a day.', 'Northcup', 'Kitchen', 24.00, 4.7, True, 15),
    ('Lunch Box', 'Stainless steel box with a plastic lid.', 'Northcup', 'Kitchen', 18.00, 4.2, True, 95),
    ('Mixing Bowls', 'Five stainless nesting steel bowls.', 'Hearthly', 'Kitchen', 34.00, 4.4, True, 110),
    ('Electric Kettle', 'Brushed stainless steel, boils a litre in three minutes.', 'Hearthly', 'Kitchen', 49.00, 4.3, True, 60),
    ('Chef Knife', 'Forged from one piece of high-carbon steel.', 'Hearthly', 'Kitchen', 79.00, 4.8, True, 35),
    ('Paring Knife', 'Small blade of carbon steel for fruit.', 'Hearthly', 'Kitchen', 12.00, 4.1, True, 130),
    ('Bread Knife', 'Long serrated steel blade.', 'Hearthly', 'Kitchen', 27.00, 4.0, False, 50),
    ('Travel Telescope', 'Light telescope with a steel tripod and a bag.', 'Skyward', 'Outdoors', 139.00, 4.2, True, 80),
    ('Telescope for Beginners', 'See the rings of Saturn on the first night.', 'Skyward', 'Outdoors', 189.00, 4.6, True, 200),
    ('Star Atlas', 'Maps for binoculars and small telescopes.', 'Paperline', 'Books', 32.00, 4.9, True, 300),
    ('Toy Telescope', 'A first telescope in stainless steel colours.', 'Playnest', 'Toys', 15.00, 3.6, True, 45),
    ('Toy Kitchen Set', 'Little stainless steel pots and pans.', 'Playnest', 'Toys', 28.00, 4.3, True, 25),
    ('Garden Trowel', 'Stainless steel blade and an ash handle.', 'Greenhand', 'Garden', 16.00, 4.5, True, 100),
    ('Raised Garden Bed', 'Galvanised steel panels, no tools needed.', 'Greenhand', 'Garden', 95.00, 4.1, True, 140),
]


def records(now):
    """The products as lines for the _bulk API."""
    for i, (title, description, brand, category, price, rating, in_stock, days) in enumerate(PRODUCTS, 1):
        yield {'index': {'_id': str(i)}}
        yield {'id': str(i), 'title': title, 'description': description, 'brand': brand, 'category': category, 'price': price, 'rating': rating,
               'in_stock': in_stock, 'created_at': (now - dt.timedelta(days=days)).strftime('%Y-%m-%dT%H:%M:%SZ')}

def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('number', nargs='?', type=int, choices=range(1, 11), metavar='number', help='run only this search (1 to 10)')
    parser.add_argument('--url', default='http://localhost:9200'); parser.add_argument('--password')
    args = parser.parse_args(); headers = {'Content-Type': 'application/json'}
    if args.password: headers['Authorization'] = 'Basic ' + base64.b64encode(f'elastic:{args.password}'.encode()).decode()

    def call(method, path, body=None, allow=()):
        data = body.encode() if isinstance(body, str) else json.dumps(body).encode() if body is not None else None
        try:
            with urllib.request.urlopen(urllib.request.Request(args.url + path, data, headers, method=method)) as r: return json.load(r)
        except urllib.error.HTTPError as e:
            if e.code not in allow: raise SystemExit(f'{method} {path}: {e.code} {e.read().decode()}')
        except urllib.error.URLError as e: raise SystemExit(f'No server at {args.url}: {e.reason}')

    call('DELETE', f'/{INDEX}', allow=(404,)); call('PUT', f'/{INDEX}', MAPPING)
    loaded = call('POST', f'/{INDEX}/_bulk?refresh=true', ''.join(json.dumps(line) + '\n' for line in records(dt.datetime.now(dt.timezone.utc))))
    if loaded['errors']: raise SystemExit(f'Loading failed: {loaded}')

    everything = {str(i): p for i, p in enumerate(PRODUCTS, 1)}
    def show(hits):
        for h in hits:
            title, _, _, category, price, rating, in_stock, days = everything[h['_id']]
            print(f"   {title:30} {category:12} ${price:<7.2f} rated {rating}  {'in stock' if in_stock else 'sold out'}  {days} days old")
    def counts(buckets): return ', '.join(f"{b['key']} {b['doc_count']}" for b in buckets) or 'none'

    for name, what in SEARCHES.items():
        if args.number and int(name[:2]) != args.number: continue
        body = json.loads(pathlib.Path(__file__).with_name(name + '.json').read_text()); result = call('POST', f'/{INDEX}/_search', body)
        hits, aggs = result['hits']['hits'], result.get('aggregations', {})
        print(f"\n{name}.json: {what}\n   {result['hits']['total']['value']} found"); show(hits)
        if name.startswith('08'):
            while hits:
                hits = call('POST', f'/{INDEX}/_search', {**body, 'search_after': hits[-1]['sort']})['hits']['hits']
                if hits: print('   -- next page'); show(hits)
        if 'categories' in aggs:
            print('   Categories:', counts(aggs['categories']['buckets'])); print('   Brands in Kitchen:', counts(aggs['in_category']['brands']['buckets'])); print('   Prices in Kitchen:', counts(aggs['in_category']['prices']['buckets']))
        for month in aggs.get('months', {}).get('buckets', []):
            price = month['price']; money = f"${price['min']:.0f} to ${price['max']:.0f}, average ${price['avg']:.0f}" if price['count'] else 'nothing added'
            print(f"   {month['key_as_string'][:7]}  {month['doc_count']} added  {money}  brands: {month['brands']['value']}  {counts(month['top_categories']['buckets'])}")


if __name__ == '__main__': main()
