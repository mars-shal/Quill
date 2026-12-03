import json, re, glob, os, statistics, collections, sys

BASE = os.path.dirname(os.path.abspath(__file__))
C2 = os.path.join(BASE, '..', 'C2_voice.md')
A2 = os.path.join(BASE, '..', 'A2_natural.md')

ABBR = re.compile(r'\b(e\.g|i\.e|et al|Fig|Figs|Eq|No|vs|approx|ca|cf|Dr|Prof|Inc|Ltd|Spp|spp|i\.e)\.$', re.I)


def split_sentences(text):
    text = re.sub(r'\s+', ' ', text).strip()
    # protect decimals and abbreviations
    text = re.sub(r'(\d)\.(\d)', r'\1<DOT>\2', text)
    parts = re.split(r'(?<=[.!?])\s+(?=[A-Z(])', text)
    out = []
    for p in parts:
        p = p.replace('<DOT>', '.').strip()
        if len(p.split()) >= 4:
            out.append(p)
    return out


def clean_md(path):
    t = open(path, encoding='utf-8').read()
    t = re.sub(r'^#+\s*', '', t, flags=re.M)
    t = re.sub(r'\*\*', '', t)
    t = re.sub(r'[ \t]+', ' ', t)
    return t


def md_paragraphs(path):
    t = clean_md(path)
    blocks = [re.sub(r'\s+', ' ', b).strip() for b in re.split(r'\n\s*\n', t) if b.strip()]
    return [b for b in blocks if len(b.split()) >= 25]


def para_stats(paras):
    wc = [len(p.split()) for p in paras]
    sc = [len(split_sentences(p)) for p in paras]
    return {
        'n': len(paras), 'words': sum(wc),
        'median_words': statistics.median(wc) if wc else 0,
        'p25_words': round(statistics.quantiles(wc, n=4)[0]) if len(wc) > 3 else None,
        'p75_words': round(statistics.quantiles(wc, n=4)[2]) if len(wc) > 3 else None,
        'median_sentences': statistics.median(sc) if sc else 0,
        'max_words': max(wc) if wc else 0,
    }


CITE = re.compile(r'\(\s*[A-Z][A-Za-zÀ-ÿ\-]+(?:\s+(?:et al\.?|and|&)\s*[A-Z][A-Za-zÀ-ÿ\-]+)?,?\s*(?:19|20)\d\d[a-z]?(?:;\s*[^)]*)?\)|\[\d+(?:[–,-]\d+)?\]')
HEDGE = re.compile(r'\b(may|might|could|suggest(?:s|ed|ing)?|appears?|likely|possibly|potentially|generally|often|typically|approximately|around|about|roughly|tend(?:s|ed)?|indicate(?:s|d)?|estimated?)\b', re.I)
FIRST = re.compile(r'\b(we|our|us|I)\b', re.I)
CONTRAST = re.compile(r'\b(however|although|though|whereas|while|yet|but|nevertheless|conversely|despite|in contrast)\b', re.I)
CAUSAL = re.compile(r'\b(therefore|thus|hence|consequently|as a result|because|due to|since|so that)\b', re.I)


def sent_stats(sents):
    n = len(sents)
    lens = [len(s.split()) for s in sents]
    first = collections.Counter()
    last = collections.Counter()
    for s in sents:
        w = re.findall(r"[A-Za-zÀ-ÿ'’-]+", s)
        if w:
            first[w[0]] += 1
            last[w[-1].lower()] += 1
    def cat(word):
        lw = word.lower()
        if lw in ('the',): return 'The'
        if lw in ('this', 'these', 'those', 'that'): return 'This/These/That'
        if lw in ('it',): return 'It'
        if lw in ('we', 'our'): return 'We/Our'
        if lw in ('in', 'at', 'for', 'by', 'with', 'from', 'on', 'as', 'during', 'within', 'across', 'over', 'under', 'after', 'before'): return 'Preposition'
        if lw in ('however', 'although', 'though', 'while', 'whereas', 'yet', 'but', 'despite'): return 'Contrast'
        if lw in ('green', 'extensive', 'intensive', 'vegetated', 'urban', 'roof', 'roofs'): return 'Green/urban subject'
        if lw in ('researchers', 'studies', 'authors', 'scientists', 'many', 'most', 'several', 'some', 'few'): return 'Researchers/quantifier'
        if lw in ('a', 'an'): return 'A/An'
        if lw in ('there',): return 'There'
        if lw in ('results', 'measurements', 'data', 'findings', 'evidence', 'simulations', 'field'): return 'Results/evidence'
        return 'Other'
    fc = collections.Counter(cat(w) for w in first)
    endcat = collections.Counter()
    for w in last:
        lw = w
        if re.search(r'(tion|sion|ment|ity|ness|ance|ence|ship|ing|ure|cy)$', lw): endcat['abstract noun/-ing'] += last[w]
        elif re.search(r'(ed|ly)$', lw): endcat['-ed/-ly'] += last[w]
        elif lw in ('roofs', 'roof', 'buildings', 'cities', 'temperature', 'temperatures', 'demand', 'energy', 'water', 'performance'): endcat['concrete noun'] += last[w]
        elif lw in ('is', 'are', 'was', 'were', 'be', 'been', 'being', 'can', 'could', 'may', 'might', 'will', 'would', 'should', 'must', 'has', 'have', 'had', 'do', 'does', 'did'):
            endcat['auxiliary/verb'] += last[w]
        else: endcat['other'] += last[w]
    per100 = lambda c: round(100 * c / max(n, 1), 1)
    text = ' '.join(sents)
    return {
        'sentences': n,
        'mean_len': round(statistics.mean(lens), 1) if lens else 0,
        'median_len': statistics.median(lens) if lens else 0,
        'p25_len': round(statistics.quantiles(lens, n=4)[0]) if len(lens) > 3 else None,
        'p75_len': round(statistics.quantiles(lens, n=4)[2]) if len(lens) > 3 else None,
        'pct_under_12': round(100 * sum(1 for x in lens if x < 12) / max(n, 1), 1),
        'pct_over_35': round(100 * sum(1 for x in lens if x > 35) / max(n, 1), 1),
        'first': {k: per100(v) for k, v in fc.most_common()},
        'end': {k: per100(v) for k, v in endcat.most_common()},
        'num_per_100': round(100 * sum(1 for s in sents if re.search(r'\d', s)) / max(n, 1), 1),
        'cite_per_100': round(100 * sum(1 for s in sents if CITE.search(s)) / max(n, 1), 1),
        'hedge_per_100': round(100 * sum(1 for s in sents if HEDGE.search(s)) / max(n, 1), 1),
        'firstperson_per_100': round(100 * sum(1 for s in sents if FIRST.search(s)) / max(n, 1), 1),
        'contrast_per_100': round(100 * sum(1 for s in sents if CONTRAST.search(s)) / max(n, 1), 1),
        'causal_per_100': round(100 * sum(1 for s in sents if CAUSAL.search(s)) / max(n, 1), 1),
        'semicolon_per_100': round(100 * text.count(';') / max(n, 1), 1),
        'emdash_per_100': round(100 * text.count('—') / max(n, 1), 1),
        'colon_per_100': round(100 * text.count(':') / max(n, 1), 1),
        'paren_per_100': round(100 * text.count('(') / max(n, 1), 1),
    }


def load_paras(b):
    ps = json.load(open(os.path.join(BASE, 'paras', b + '.json')))
    out = []
    for p in ps:
        t = re.sub(r'\s+', ' ', p['text']).strip()
        if p.get('heading'):
            continue
        if re.match(r'^(Fig\.|Figure|Table|https?:|©|Received|Available online|Contents lists|Journal homepage|E-mail|\* Corresponding)', t, re.I):
            continue
        if len(t.split()) < 25:
            continue
        digits = sum(c.isdigit() for c in t) / max(len(t), 1)
        if digits > 0.08:
            continue
        if re.search(r'(World Green Roof Congress|Page \d+$)', t):
            continue
        out.append(t)
    # merge cross-page / mid-sentence fragments
    merged = []
    for t in out:
        if merged and (not re.search(r'[.!?)]$', merged[-1]) or t[:1].islower()):
            if len(merged[-1].split()) + len(t.split()) < 420:
                merged[-1] = merged[-1].rstrip('-') + ('' if merged[-1].endswith('-') else ' ') + t
                continue
        merged.append(t)
    return merged


if __name__ == '__main__':
    result = {}
    for f in sorted(glob.glob(os.path.join(BASE, 'paras', 'p*.json'))):
        b = os.path.basename(f)[:-5]
        paras = load_paras(b)
        full = ' '.join(paras)
        sents = split_sentences(full)
        result[b] = {'paragraphs': para_stats(paras), 'sentences': sent_stats(sents)}
    for name, path in [('C2', C2), ('A2', A2)]:
        paras = md_paragraphs(path)
        text = ' '.join(paras)
        result[name] = {'paragraphs': para_stats(paras), 'sentences': sent_stats(split_sentences(text))}
    with open(os.path.join(BASE, 'style_metrics.json'), 'w') as f:
        json.dump(result, f, indent=1)
    for k, v in result.items():
        p, s = v['paragraphs'], v['sentences']
        print(f"{k}: paras={p['n']} words={p['words']} medp={p['median_words']} p25-75={p['p25_words']}-{p['p75_words']} medsent/para={p['median_sentences']} | sents={s['sentences']} mean={s['mean_len']} med={s['median_len']} <12w={s['pct_under_12']}% >35w={s['pct_over_35']}% num={s['num_per_100']} cite={s['cite_per_100']} hedge={s['hedge_per_100']} 1st={s['firstperson_per_100']} contrast={s['contrast_per_100']} semi={s['semicolon_per_100']} dash={s['emdash_per_100']}")
    print()
    for k in ['C2', 'p09', 'p04', 'p06']:
        print(k, 'FIRST', result[k]['sentences']['first'])
        print(k, 'END', result[k]['sentences']['end'])
