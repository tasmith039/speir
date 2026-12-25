"""Searches in fields with synonyms, n-grams, shingles and split words: what is found, the scores and the highlights.

    tests/fuzzers/synonyms.py 1 1500          seed, and how many requests
    tests/fuzzers/synonyms.py 1 1500 show     with highlights
"""
import itertools,sys
from common import *
r=random.Random(int(sys.argv[1]) if len(sys.argv)>1 else 1)
N=int(sys.argv[2]) if len(sys.argv)>2 else 1500
SHOW='show' in sys.argv
V='ny new york laptop notebook tv television telly set wifi wi fi network usa united states of america the red fox foxes run running cheap WiFi6 power-shot PowerShot500 it café'.split()
RULES=['ny, new york, big apple','laptop, notebook','tv => television, telly set','wifi, wi fi network','usa, united states of america','red fox => fox','run, running, jog']
def f(**k): return k
ANALYSIS={'filter':{
  'graph':f(type='synonym_graph',synonyms=RULES),'plain':f(type='synonym',synonyms=RULES),'short':f(type='synonym',synonyms=['laptop, notebook','run => running, jog','fox, foxes']),
  'edge':f(type='edge_ngram',min_gram=2,max_gram=6),'grams':f(type='ngram',min_gram=2,max_gram=3),'pairs':f(type='shingle',min_shingle_size=2,max_shingle_size=3),'only':f(type='shingle',output_unigrams=False),
  'split':f(type='word_delimiter_graph',preserve_original=True,catenate_all=True),'the':f(type='stop',stopwords=['the','of']),'twice':f(type='multiplexer',filters=['lowercase','lowercase, porter_stem'])},
 'tokenizer':{'edge':f(type='edge_ngram',min_gram=1,max_gram=5,token_chars=['letter','digit']),'grams':f(type='ngram',min_gram=2,max_gram=3)},
 'analyzer':{'graph':f(tokenizer='standard',filter=['lowercase','graph']),'graph_the':f(tokenizer='standard',filter=['lowercase','graph','the']),'the_graph':f(tokenizer='standard',filter=['lowercase','the','graph']),
  'plain':f(tokenizer='standard',filter=['lowercase','plain']),'short':f(tokenizer='standard',filter=['lowercase','the','short']),'edge':f(tokenizer='standard',filter=['lowercase','edge']),'grams':f(tokenizer='standard',filter=['lowercase','grams']),
  'pairs':f(tokenizer='standard',filter=['lowercase','pairs']),'only':f(tokenizer='standard',filter=['lowercase','only']),'split':f(tokenizer='whitespace',filter=['split','lowercase']),'twice':f(tokenizer='standard',filter=['twice']),
  'edge_t':f(tokenizer='edge',filter=['lowercase']),'grams_t':f(tokenizer='grams',filter=['lowercase'])}}
def t(a,s=None): return {'type':'text','analyzer':a,**({'search_analyzer':s} if s else {})}
FIELDS={'a':t('standard','graph'),'b':t('standard','short'),'c':t('short'),'d':t('plain'),'e':t('edge','standard'),'g':t('grams'),'h':t('pairs'),'i':t('split'),'j':t('twice'),'k':t('edge_t','standard'),'l':t('grams_t'),'m':t('standard','the_graph'),'o':t('standard','graph_the'),'p':t('only'),'q':t('english'),'s':t('cjk')}
def text(a,b): return ' '.join(r.choice(V) if r.random()<.9 else r.choice(['東京都','x','9']) for _ in range(r.randint(a,b)))
def doc(i):
    d={'n':i}
    v=text(1,12)
    for k in FIELDS:
        if r.random()<.85: d[k]=v if r.random()<.5 else text(1,12) if r.random()<.8 else [text(1,4),text(1,4)]
    return d
def pick(): return r.choice([*FIELDS]+['a','b','c','m','e']*2)
def words(a=1,b=4):
    s=' '.join(r.choice(V) for _ in range(r.randint(a,b)))
    return s if r.random()<.8 else s+' '
def fields(n): return [x+r.choice(['','','^2']) for x in r.sample([*FIELDS],n)]
def some(**k): return {a:b for a,b in k.items() if r.random()<.3}
def match():
    x=r.random(); q=words()
    if x<.35: return {'match':{pick():{'query':q,**some(operator='and',minimum_should_match=r.choice([1,2,'60%']),auto_generate_synonyms_phrase_query=r.random()<.3,fuzziness=r.choice([1,'AUTO']),analyzer=r.choice(['graph','short','graph_the']))}}}
    if x<.5: return {'match_phrase':{pick():{'query':q,**some(slop=r.randint(0,3),analyzer=r.choice(['graph','short','graph_the']))}}}
    if x<.58: return {'match_phrase_prefix':{pick():{'query':q,**some(max_expansions=r.choice([1,2,5,50]),slop=1)}}}
    if x<.66: return {'match_bool_prefix':{pick():{'query':q,**some(operator='and',minimum_should_match=2)}}}
    if x<.76: return {'multi_match':{'query':q,'fields':fields(2),'type':r.choice(['best_fields','most_fields','phrase','phrase_prefix','bool_prefix']),**some(operator='and',minimum_should_match=2,auto_generate_synonyms_phrase_query=False)}}
    if x<.8: a=r.choice([['a^2','a'],['c','c'],['g','g^3']]); return {'multi_match':{'query':q,'fields':r.choice([['a','a2'],['b','b2^2'],['a','a2^3']]),'type':'cross_fields',**some(operator='and',auto_generate_synonyms_phrase_query=False)}}
    if x<.9: return {r.choice(['query_string','simple_query_string']):{'query':r.choice([q,'"%s"'%q.strip(),f'{q} AND {words()}',f'({q}) -{words(1,1)}',f'+({q}) {words()}']),'fields':fields(r.choice([1,1,2])),**some(default_operator='and',minimum_should_match=2,auto_generate_synonyms_phrase_query=False)}}
    if x<.95: return {'intervals':{pick():{'match':{'query':q,**some(ordered=True,max_gaps=r.randint(0,3))}}}}
    return {'term':{pick():r.choice(V)}} if r.random()<.6 else {r.choice(['prefix','fuzzy']):{pick():r.choice(V)[:4]}}
def near():
    f=pick(); k=r.random(); one=lambda: {'span_term':{f:r.choice(V).lower()[:r.choice([2,3,9])]}}
    if k<.3: return {'more_like_this':{'fields':r.sample([*FIELDS],2),'like':[words(2,6),{'_id':str(r.randint(0,399))}][:r.randint(1,2)],'min_term_freq':1,'min_doc_freq':r.randint(1,5),**some(max_query_terms=4,minimum_should_match=1)}}
    if k<.7: return {'span_near':{'clauses':[one(),r.choice([one(),{'span_or':{'clauses':[one(),one()]}}])],'slop':r.randint(0,4),'in_order':r.random()<.5}}
    return {'function_score':{'query':match(),'functions':[{'filter':match(),'weight':2}]}}
def query():
    if r.random()<.8: return match()
    if not SHOW and r.random()<.4: return near()
    return {'bool':{r.choice(['must','should','filter']):[match() for _ in range(2)],**some(must_not=[match()],should=[match()])}}
if __name__=='__main__':
    m={'properties':{**FIELDS,'a2':FIELDS['a'],'b2':FIELDS['b'],'n':{'type':'integer'}}}
    def two(i): d=doc(i); d['a2'],d['b2']=text(1,6),text(1,6); return d
    d=Diff(m,[two(i) for i in range(400)],{'max_ngram_diff':5,'analysis':ANALYSIS})
    for _ in range(N):
        b={'query':query(),'sort':['_score','n'],'track_scores':True}
        if SHOW: b.update(size=20,highlight={'fields':{x:{} for x in {pick(),pick(),pick()}},**some(number_of_fragments=r.choice([0,1,3]),fragment_size=r.choice([20,60]),require_field_match=False)})
        d.search(b,cut=900)
    d.done()
