#!/usr/bin/env python3
"""Analyzers, tokenizers, filters and char filters, through [_analyze]: languages, chains, html, synonyms or scripts"""
import re,sys
SEED,N=int(sys.argv[1]),int(sys.argv[2]); MODE=sys.argv[3] if len(sys.argv)>3 else 'chains'
import common; from common import *
Q=random.Random(SEED); c=Q.choice
SRC=pathlib.Path(__file__).resolve().parents[2]/'src/analysis'
def lines(f): return [w for w in (SRC/'lists'/(f+'.txt')).read_text().split('\n') if w]
def literals(t): return [json.loads('"'+re.sub(r'\\u\{([0-9a-fA-F]+)\}',lambda m:'\\u%04x'%int(m[1],16),x)+'"') for x in re.findall(r'"((?:[^"\\\n]|\\u\{[0-9a-fA-F]+\}|\\["\\nt])*)"',t)]
class Both:
    def __init__(s): s.server=Server().start(); s.sp=f'http://127.0.0.1:{s.server.port}'; s.n=s.bad=s.refused=0; s.why={}
    def show(s,r): return [(t['token'],t['start_offset'],t['end_offset'],t['type'],t['position'],t.get('positionLength',1)) for t in r[1]['tokens']] if r[0]==200 else (r[0],json.dumps(r[1])[:400])
    def ask(s,b,cut=300,path='/_analyze'):
        s.n+=1; a,o=call(ES,'POST',path,b),call(s.sp,'POST',path,b)
        if a[0]!=200 and o[0]!=200: return False
        if o[0]!=200 and 'support' in json.dumps(o[1]): s.refused+=1; k=re.sub(r'\[_anon.*?\]','',o[1]['error']['reason'])[:110]; s.why[k]=s.why.get(k,0)+1; return True
        x,y=s.show(a),s.show(o)
        if x==y: return True
        if a[0]==200 and any('\ud800'<=z<='\udfff' for t in x for z in t[0]): return True # half a character
        if '\\b' in json.dumps(b) and any('\u0300'<=z<='\u036f' or '\u0e31'<=z<='\u0e4e' or z in '\u17d2\u17c2\u094d\u0947\u1039' or '\u064b'<=z<='\u0652' or '\u0eb1'<=z<='\u0ecd' or '\u1000'<=z<='\u109f' for z in str(b['text'])): return True # README: \b next to a mark
        if 'limit' in json.dumps(b) and [(z[0],*z[3:]) for z in x]==[(z[0],*z[3:]) for z in y]: return True # README: where a text ends that [limit] cut short
        if 'char_filter' in b and any(z>'\uffff' or '\u0e00'<=z<='\u109f' or '\u1780'<=z<='\u17ff' for t in x+y for z in str(t[0])): return True # offsets in the middle of a character
        s.bad+=1
        if s.bad>25: return False
        if a[0]==200==o[0]:
            if 'max_token_length' in json.dumps(b) and any(z>'\uffff' for t in b['text'] for z in t): s.bad-=1; return True # Lucene stops at a character that doesn't fit
            i=next((i for i,(p,q) in enumerate(zip(x,y)) if p!=q),min(len(x),len(y)))
            t=b['text']; t=''.join(z+' ' for z in t) if isinstance(t,list) else t
            u=t.encode('utf-16-le'); at=(x+y)[i][1] if i<len(x) else (y[i][1] if i<len(y) else 0)
            print('DIFF',json.dumps({k:v for k,v in b.items() if k!='text'},ensure_ascii=False)[:cut],'\n   at',repr(u[2*max(0,at-25):2*(at+35)].decode('utf-16-le','replace')),'\n   ES   ',x[max(0,i-1):i+4],len(x),'\n   Speir',y[max(0,i-1):i+4],len(y))
        else: print('DIFF',json.dumps(b,ensure_ascii=False)[:cut+200],'\n   ES   ',str(x)[:300],'\n   Speir',str(y)[:300])
        return False
    def done(s):
        for k,v in sorted(s.why.items(),key=lambda x:-x[1])[:12]: print('refused',v,k)
        print(f'{s.n} compared, {s.bad} differ, {s.refused} refused'); s.server.stop(); sys.exit(s.bad>0)
SNOW={f.stem for f in (SRC/'snowball').glob('*.rs')}
LIGHT=(SRC/'light.rs').read_text()+(SRC/'stemmers.rs').read_text()
def vocabulary(lang,n=1500):
    base=lines(lang) if (SRC/'lists'/(lang+'.txt')).exists() else lines('dutch')+'running horses national happily generously'.split()
    ends=literals((SRC/'snowball'/(lang+'.rs')).read_text()) if lang in SNOW else []
    m=re.findall(r'(?s)pub mod '+lang[:6]+r'\w* \{.*?\n\}',LIGHT); ends+=[e for x in m for e in literals(x)]
    if lang in('portuguese','galician'): ends+=re.findall(r'"([^"]*)"',(SRC/'lists'/(lang+'.rslp')).read_text())
    ends=[e for e in ends if e and len(e)<12] or base
    letters=[x for w in base for x in w if x!="'"]; out=list(base)
    def word():
        k=Q.random()
        w=''.join(c(letters) for _ in range(Q.randint(1,7))) if k<.6 else c(base) if k<.8 else c(base)+c(base)
        for _ in range(c([0,1,1,1,2,2,3])): w+=c(ends)
        if Q.random()<.1: w=c(ends)+w
        if Q.random()<.05: w=w.upper()
        if Q.random()<.05: w=w.capitalize()
        return w
    return out+[word() for _ in range(n)]
LANGS='arabic armenian basque bengali brazilian bulgarian catalan cjk czech danish dutch english estonian finnish french galician german greek hindi hungarian indonesian irish italian latvian lithuanian norwegian persian portuguese romanian russian serbian sorani spanish swedish turkish'.split()
STEMS={'english':['english','porter','porter2','light_english','minimal_english','possessive_english'],'finnish':['light_finnish'],'french':['light_french','minimal_french'],'galician':['minimal_galician'],'german':['light_german','minimal_german','german2'],'hungarian':['light_hungarian'],'italian':['light_italian'],'norwegian':['light_norwegian','minimal_norwegian','light_nynorsk','minimal_nynorsk'],'portuguese':['light_portuguese','minimal_portuguese','portuguese_rslp'],'russian':['light_russian'],'spanish':['light_spanish','spanish_plural'],'swedish':['light_swedish'],'dutch':[]}
SNOWBALL={'english':['English','Porter'],'german':['German','German2'],'dutch':['Dutch']}
NORMAL='arabic_normalization bengali_normalization german_normalization hindi_normalization indic_normalization persian_normalization scandinavian_folding scandinavian_normalization serbian_normalization sorani_normalization decimal_digit asciifolding cjk_width lowercase uppercase'.split()
EVERY='arabic basque hindi german danish russian greek turkish persian sorani cjk bengali serbian french'.split()
def pieces(l,n=300):
    for i in range(0,len(l),n): yield ' '.join(l[i:i+n])
SCRIPTS=['Ünïcödé','straße','İstanbul','ISPARTA','ǅ','ﬁne','Ⅷ','٣٤','१२','１２ＡＢ','日本語','東京都','トウキョウ','ｶﾞｷﾞ','ﾊﾟｿｺﾝ','ひらがな','한국어','สวัสดีครับ','ພາສາ','မြန်မာ','ខ្មែរ','👍🏽','👩‍👩‍👧','🇳🇴🇸🇪','#️⃣','©','½','m²','①','a\u0301b','e\u0308','\u200bx','x\u00ady','नमस्ते','বাংলা','שלום','العَرَبِيَّة','كتاب۳','Ελληνικά','ΆΣ','Щука','𝒳z','𠀀𠀁','①②','㍿','々','〆切','ー','ゝ','゛','ｰ','ᄒ','ꥠ','_a_b_','a.b','3.14','1,000','a:b','x·y',"o'neil's",'l’avion','“q”','foo@bar.com','http://a.b/c?d=e','C++','wi-fi','PowerShot500','XL500','SD500-42','aB3dE','AT&T','\u3000','\u2028','\t','\r\n','\u00a0','\u1c80','\U0001F600','\U0001D7D8','\uff9e','\u0e01\u0e31','ⅳ','\u2e80','\u31f0']
PLAIN="the quick brown fox a red Lamp of brass and cake in New York united states usa Usa is it running boxes l'art the of the not A b c dd eee Foxes FOX".split()
def text(n=None):
    out=''
    for _ in range(n or Q.randint(1,12)): out+=(c(PLAIN) if Q.random()<.7 else c(SCRIPTS))+(c([' ']*8+['','-','  ',', ','. ','/','_',"'",'\n',' & ']))
    return out if Q.random()<.5 else out.strip()
def upto(a,b): return Q.randint(a,b)
def maybe(d,p,k,f):
    if Q.random()<p: d[k]=f()
def tokenizer():
    k=c(['standard']*4+['whitespace']*4+['letter','lowercase','keyword','ngram','edge_ngram','pattern','char_group','path_hierarchy','simple_pattern','simple_pattern_split'])
    d={'type':k}
    if k in('standard','whitespace'): maybe(d,.2,'max_token_length',lambda:upto(1,6))
    if k in('ngram','edge_ngram'):
        d['min_gram']=upto(1,3); d['max_gram']=d['min_gram']+(c([0,1]) if k=='ngram' else upto(0,5)); maybe(d,.6,'token_chars',lambda:Q.sample(['letter','digit','whitespace','punctuation','symbol','custom'],upto(1,3)))
        if 'custom' in d.get('token_chars',[]): d['custom_token_chars']="_-'"
    if k=='pattern': maybe(d,.8,'pattern',lambda:c(PATTERNS)); maybe(d,.3,'group',lambda:c([0,1,-1])); maybe(d,.2,'flags',lambda:c(['CASE_INSENSITIVE','DOTALL|COMMENTS']))
    if k=='char_group': d['tokenize_on_chars']=Q.sample(['whitespace','letter','digit','punctuation','symbol','-','a','\\n',"'",'e','\\u0041'],upto(1,4)); maybe(d,.2,'max_token_length',lambda:upto(1,5))
    if k=='path_hierarchy': maybe(d,.4,'delimiter',lambda:c(['-',' ','.','_'])); maybe(d,.3,'replacement',lambda:c('+/ ')); maybe(d,.3,'skip',lambda:upto(0,3)); maybe(d,.4,'reverse',lambda:True)
    if k.startswith('simple'): d['pattern']=c(['[a-z]+','[0-9]{3}','a|ab|abc','[ /]+','x*','(the|t)[a-z]?','.','..','[^ ]+','brown fox','"','~a'])
    return k if len(d)==1 and Q.random()<.5 else d
PATTERNS=['\\W+','\\s+',',','(?<=\\p{Lower})(?=\\p{Upper})','(\\w)(\\w*)',"[^\\p{L}\\d]+|(?<=\\D)(?=\\d)",'x*','\\b','(a|e)','([a-z]+)([A-Z0-9]+)','(?i)THE','.','\\p{IsLatin}+','[aeiou&&[^e]]','^\\w','\\w$','','(?=o)','o(?!x)','[\\s\\p{Punct}]','(q)?u']
def pat(): return c(PATTERNS)
def pick(n=3): return [c(PLAIN) if Q.random()<.8 else c(SCRIPTS) for _ in range(upto(1,n))]
ONE=['lowercase','uppercase','asciifolding','trim','reverse','apostrophe','decimal_digit','cjk_width','porter_stem','elision','stop','length','truncate','keep','keep_types','keyword_marker','stemmer_override','pattern_replace','german_normalization','scandinavian_folding','stemmer','snowball']
REST=['limit','unique','remove_duplicates','ngram','edge_ngram','shingle','common_grams','cjk_bigram','fingerprint','keyword_repeat','flatten_graph','pattern_capture','word_delimiter_graph','multiplexer','synonym','synonym_graph']
def rules():
    w=lambda:' '.join(c(PLAIN+['wi-fi','XL500']) for _ in range(c([1,1,1,2,2,3])))
    return [(', '.join(w() for _ in range(upto(1,3)))+(' => '+', '.join(w() for _ in range(upto(1,2))) if Q.random()<.4 else '')) for _ in range(upto(1,5))]
def filt(k=None):
    k=k or c(ONE*2+REST*3); d={'type':k}
    if k=='lowercase': maybe(d,.3,'language',lambda:c(['greek','irish','turkish']))
    if k=='asciifolding': maybe(d,.4,'preserve_original',lambda:True)
    if k=='elision': d['articles']=['l','o','L']; maybe(d,.4,'articles_case',lambda:True)
    if k=='stop': maybe(d,.6,'stopwords',lambda:c(['_none_','_french_',pick(6),['_english_','fox']])); maybe(d,.3,'ignore_case',lambda:True); maybe(d,.3,'remove_trailing',lambda:False)
    if k=='length': maybe(d,.6,'min',lambda:upto(0,3)); maybe(d,.6,'max',lambda:upto(3,6))
    if k=='truncate': d['length']=upto(1,5)
    if k=='keep': d['keep_words']=pick(12); maybe(d,.4,'keep_words_case',lambda:True)
    if k=='keep_types': d['types']=Q.sample(['<ALPHANUM>','<NUM>','word','<EMOJI>','<IDEOGRAPHIC>','<HANGUL>','<KATAKANA>','<HIRAGANA>','<SOUTHEAST_ASIAN>','shingle','SYNONYM'],4); maybe(d,.4,'mode',lambda:c(['include','exclude']))
    if k=='keyword_marker': d.update(c([{'keywords':pick(6)},{'keywords_pattern':c(['f.*','[A-Z]+','fox','(?i)RUN.*'])}])); maybe(d,.3,'ignore_case',lambda:True)
    if k=='stemmer_override': d['rules']=[f'{", ".join(pick(2))} => {c(PLAIN)}' for _ in range(3)]
    if k=='pattern_replace': d['pattern']=pat(); maybe(d,.7,'replacement',lambda:c(['','_','$0$0','<$0>','x\\$'])); maybe(d,.3,'all',lambda:False); maybe(d,.2,'flags',lambda:'CASE_INSENSITIVE')
    if k=='stemmer': d['language']=c(['english','light_french','porter2','possessive_english','russian','light_german'])
    if k=='snowball': maybe(d,.5,'language',lambda:c(['French','German','Turkish']))
    if k=='limit': d['max_token_count']=upto(1,6); maybe(d,.3,'consume_all_tokens',lambda:True)
    if k=='unique': maybe(d,.5,'only_on_same_position',lambda:True)
    if k in('ngram','edge_ngram'): d['min_gram']=upto(1,3); d['max_gram']=d['min_gram']+(c([0,1]) if k=='ngram' else upto(0,4)); maybe(d,.4,'preserve_original',lambda:True)
    if k=='edge_ngram': maybe(d,.3,'side',lambda:'back')
    if k=='shingle':
        maybe(d,.4,'min_shingle_size',lambda:upto(2,3)); d['max_shingle_size']=d.get('min_shingle_size',2)+upto(0,2); maybe(d,.4,'output_unigrams',lambda:False); maybe(d,.3,'output_unigrams_if_no_shingles',lambda:True); maybe(d,.2,'token_separator',lambda:c(['','+'])); maybe(d,.2,'filler_token',lambda:c(['','*']))
    if k=='common_grams': d['common_words']=pick(6)+['the','of']; maybe(d,.4,'query_mode',lambda:True); maybe(d,.3,'ignore_case',lambda:True)
    if k=='cjk_bigram': maybe(d,.4,'ignored_scripts',lambda:Q.sample(['han','hiragana','katakana','hangul'],upto(1,2))); maybe(d,.5,'output_unigrams',lambda:True)
    if k=='fingerprint': maybe(d,.3,'separator',lambda:'+'); maybe(d,.3,'max_output_size',lambda:c([5,20]))
    if k=='pattern_capture': d['patterns']=[c(['(\\w)(\\w*)','(\\d+)','([a-z]+)([A-Z0-9]+)','(o.)','((q)u)','^(..)','x*','([^@]+)']) for _ in range(upto(1,3))]; maybe(d,.4,'preserve_original',lambda:False)
    if k=='word_delimiter_graph':
        for f in ['generate_word_parts','generate_number_parts','split_on_case_change','split_on_numerics','stem_english_possessive','adjust_offsets']: maybe(d,.2,f,lambda:False)
        for f in ['catenate_words','catenate_numbers','catenate_all','preserve_original','ignore_keywords']: maybe(d,.3,f,lambda:True)
        maybe(d,.2,'protected_words',lambda:pick(3)+['wi-fi']); maybe(d,.2,'type_table',lambda:c([['- => ALPHA'],['_ => DIGIT','& => ALPHANUM'],['x => SUBWORD_DELIM'],['\\u0041 => LOWER']]))
    if k=='multiplexer': d['filters']=[c(['lowercase','lowercase, porter_stem','uppercase','reverse','trim','truncate']+(['stop'] if MODE!='chains' else [])) for _ in range(upto(1,3))]; maybe(d,.4,'preserve_original',lambda:False)
    if k in('synonym','synonym_graph'): d['synonyms']=rules(); maybe(d,.3,'expand',lambda:False); maybe(d,.6,'lenient',lambda:True)
    return k if k=='keyword_repeat' or len(d)==1 and k!='truncate' and Q.random()<.3 else d
def charf():
    k=c(['html_strip','mapping','pattern_replace']); d={'type':k}
    if k=='html_strip': maybe(d,.3,'escaped_tags',lambda:['b','P'])
    if k=='mapping': m={c(['a','the','the ','&','ab','q','x','é','\\n','👍','o','ox','fox','-']):c(['','and','A',' ','\\u0020','👍👍','xyz']) for _ in range(upto(1,4))}; d['mappings']=[f'{a} => {b}' for a,b in m.items()]
    if k=='pattern_replace': d['pattern']=pat(); maybe(d,.7,'replacement',lambda:c(['','_','$0$0','<$0>',' ']))
    return d
TESTS=['token.term.length() %s %d','token.position %s %d','token.position %% 2 == 0','token.positionIncrement %s 1','token.positionLength > 1','token.startOffset %s %d','token.endOffset %s %d',"token.type == '<ALPHANUM>'","token.type == 'SYNONYM'",'token.keyword','!token.isKeyword()',
    "token.term.toString().contains('o')","token.term.charAt(0) >= (char)'a' && token.term.charAt(0) <= (char)'z'","token.term.toString() ==~ /[a-zA-Z]+/",'true','false',"['the','of','a','Usa'].contains(token.getTerm().toString())","token.term.toString().toLowerCase().hashCode() %% 3 == 0","token.term.codePoints().count() %s %d"]
def test():
    t=c(TESTS); n=t.count('%s'); t=t%((c(['>','<','==','>=','!=']),upto(0,20 if 'Offset' in t else 6)) if '%d' in t else (c(['>','==']),)*n)
    return t if Q.random()<.75 else f'({t}) {c(["&&","||"])} ({test()})'
def scripted(names): return {'type':'predicate_token_filter','script':{'source':test()}} if Q.random()<.3 else {'type':'condition','filter':[c(names) for _ in range(c([1,1,1,2,3]))],'script':{'source':test()}}
def named(b):
    """An index with filters of all kinds by name: those in a condition can't be described there."""
    plain=[k for k in ONE+REST if k not in('length','truncate','keep','keep_types','keyword_marker','stemmer_override','pattern_replace','limit','common_grams','pattern_capture','multiplexer','synonym','synonym_graph','elision')]; filters={}
    for i in range(160):
        d=filt(c([k for k in ONE+REST if k!='limit'])) if i<130 else scripted([*filters])
        if not isinstance(d,dict): continue
        filters[f'f{i}']=d; made=[]
        for to in (ES,b.sp): call(to,'DELETE','/named'); made.append(call(to,'PUT','/named',{'settings':{'max_ngram_diff':9,'analysis':{'filter':filters}}})[0])
        if made!=[200,200]: del filters[f'f{i}']
    for to in (ES,b.sp): call(to,'DELETE','/named'); assert call(to,'PUT','/named',{'settings':{'max_ngram_diff':9,'analysis':{'filter':filters}}})[0]==200
    print(len(filters),'filters by name'); return filters,plain
if __name__=='__main__':
    b=Both()
    if MODE=='scripts': filters,plain=named(b)
    if MODE=='languages':
        for l in sys.argv[4:] or LANGS:
            v=vocabulary(l,N); 
            for t in pieces(v): b.ask({'analyzer':l,'text':t})
            for s in STEMS.get(l,[])+([l] if l not in('english','cjk','persian') or l=='persian' else []):
                for t in pieces(v): b.ask({'tokenizer':'whitespace','filter':[{'type':'stemmer','language':s}],'text':t})
            for s in SNOWBALL.get(l,[l.capitalize()] if l in SNOW else []):
                for t in pieces(v): b.ask({'tokenizer':'whitespace','filter':[{'type':'snowball','language':s}],'text':t})
            if l in EVERY:
                for n in NORMAL:
                    for t in pieces(v): b.ask({'tokenizer':'whitespace','filter':[n],'text':t})
    for _ in range(N if MODE!='languages' else 0):
        if MODE=='html':
            T=['<','>','</','/>','<b>','</b>','<p>','</p>','<br>','<br/>','<a href="x">','<a href=\'>\'>','<!--','-->','<!-- x -->','<script>','</script>','<style type="a">','</style>','&amp;','&lt;','&eacute;','&nbsp;','&#233;','&#xe9;','&#xD83D;&#xDE00;','&bogus;','&amp','&','"',"'",'=',' ','\n','a','B','x y','<![CDATA[',']]>','<!DOCTYPE html>','<?xml version="1"?>','?>','<x:y z>','<img src="a>b" alt=\'c\'>','<!--#include "x" -->','\\"','<P CLASS=x>','</ b >','< b>','1<2','é','👍','<br class="q">','<title>','<b','<input disabled>','&copy;','&#0;','&#99999999;','&#x;','<b><i>','</i ></b>']
            t=''.join(c(T) for _ in range(upto(1,12))); f={'type':'html_strip'}; maybe(f,.3,'escaped_tags',lambda:Q.sample(['b','p','br','script','A'],2)); b.ask({'tokenizer':c(['whitespace','keyword','standard']),'char_filter':[f],'text':t},600); continue
        if MODE=='scripts':
            some=[*filters]+plain; d={'tokenizer':c(['standard']*3+['whitespace','letter']),'filter':[*[c(some) for _ in range(c([0,0,1]))],scripted(some),*[c(some) for _ in range(c([0,0,1]))]],'text':[text() for _ in range(upto(1,3))]}
            used=[x for f in d['filter'] for x in (f.get('filter',[]) if isinstance(f,dict) else [f])]; inside=[y for x in used for y in filters.get(x,{}).get('filter',[])]; k=json.dumps([filters.get(x,x) for x in used+inside])
            if any(x in k for x in ('fingerprint','multiplexer')): d['text']=d['text'][0]
            if k.count('common_grams')<2 and not b.ask(d,900,'/named/_analyze') and b.bad<25: print('       ',{x:filters[x] for x in used+inside if x in filters})
            continue
        if MODE=='synonyms': d={'tokenizer':c(['standard','whitespace']),'filter':[*(['lowercase'] if Q.random()<.5 else []),*([{'type':'stop','stopwords':['of','a']}] if Q.random()<.3 else []),{**filt(c(['synonym','synonym_graph'])),'lenient':Q.random()<.8},*(['flatten_graph'] if Q.random()<.4 else [filt()] if Q.random()<.3 else [])],'text':' '.join(c(PLAIN) for _ in range(upto(1,14)))}
        elif MODE=='tokenizers': d={'tokenizer':tokenizer(),'text':[text() for _ in range(upto(1,3))]}
        elif MODE=='filters': d={'tokenizer':c(['standard','whitespace']),'filter':[*(['lowercase'] if Q.random()<.3 else []),filt()],'text':text()}
        elif MODE=='chars': d={'tokenizer':c(['standard','whitespace','keyword']),'char_filter':[charf() for _ in range(upto(1,2))],'text':text()}
        else: d={'tokenizer':tokenizer(),'char_filter':[charf() for _ in range(c([0,0,1]))],'filter':[filt() for _ in range(upto(0,4))],'text':[text() for _ in range(upto(1,2))]}
        k=json.dumps(d)
        if isinstance(d['text'],list) and any(x in k for x in ('fingerprint','multiplexer','limit')): d['text']=d['text'][0] # where the next text starts
        if k.count('common_grams')>1: continue
        b.ask(d,1500)
    if MODE=='scripts': call(ES,'DELETE','/named')
    b.done()
