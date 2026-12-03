import json, re, os, statistics, collections

BASE = os.path.dirname(os.path.abspath(__file__))
GOOD = ['p02', 'p03', 'p04', 'p05', 'p07', 'p09', 'p10']
ABBR = re.compile(r'\b(e\.g|i\.e|et al|Fig|Figs|Eq|No|vs|approx|ca|cf|Dr|Prof|Inc|Ltd|Spp|spp)\.$', re.I)
CITE = re.compile(r'\(\s*[A-Z][A-Za-zÀ-ÿ\-]+(?:\s+(?:et al\.?|and|&)\s*[A-Z][A-Za-zÀ-ÿ\-]+)?,?\s*(?:19|20)\d\d[a-z]?(?:;\s*[^)]*)?\)|\[\d+(?:[–,-]\d+)?\]')
HEDGE = re.compile(r'\b(may|might|could|suggest(?:s|ed|ing)?|appears?|likely|possibly|potentially|generally|often|typically|approximately|around|about|roughly|tend(?:s|ed)?|indicat(?:e|es|ed)|estimat(?:e|es|ed)|seem(?:s|ed)?)\b', re.I)
FIRST = re.compile(r'\b(we|our|us|I)\b', re.I)
CONTRAST = re.compile(r'\b(however|although|though|whereas|while|yet|but|nevertheless|conversely|despite|in contrast)\b', re.I)
CAUSAL = re.compile(r'\b(therefore|thus|hence|consequently|as a result|because|due to|since|so that)\b', re.I)


def split_sentences(text):
    text = re.sub(r'\s+', ' ', text).strip()
    text = re.sub(r'(\d)\.(\d)', r'\1<DOT>\2', text)
    parts = re.split(r'(?<=[.!?])\s+(?=[A-Z(])', text)
    out = []
    for p in parts:
        p = p.replace('<DOT>', '.').strip()
        if len(p.split()) >= 5:
            out.append(p)
    return out


def md_paras(path):
    t = open(path, encoding='utf-8').read()
    t = re.sub(r'^#+\s*', '', t, flags=re.M).replace('**', '')
    blocks = [re.sub(r'\s+', ' ', b).strip() for b in re.split(r'\n\s*\n', t) if b.strip()]
    return [b for b in blocks if len(b.split()) >= 25]


def metrics(paras):
    wc = [len(p.split()) for p in paras]
    sents = split_sentences(' '.join(paras))
    n = len(sents)
    lens = [len(s.split()) for s in sents]
    first = collections.Counter()
    last = collections.Counter()
    for s in sents:
        w = re.findall(r"[A-Za-zÀ-ÿ'’-]+", s)
        if w:
            first[w[0]] += 1
            last[w[-1].lower()] += 1
    text = ' '.join(sents)
    return {
        'paras': len(paras), 'words': sum(wc),
        'pmed': statistics.median(wc), 'p25': round(statistics.quantiles(wc, n=4)[0]),
        'p75': round(statistics.quantiles(wc, n=4)[2]),
        'sents': n, 'smed': statistics.median(lens),
        'smean': round(statistics.mean(lens), 1),
        'pct_lt12': round(100 * sum(1 for x in lens if x < 12) / n, 1),
        'pct_gt35': round(100 * sum(1 for x in lens if x > 35) / n, 1),
        'num': round(100 * sum(1 for s in sents if re.search(r'\d', s)) / n, 1),
        'cite': round(100 * sum(1 for s in sents if CITE.search(s)) / n, 1),
        'hedge': round(100 * sum(1 for s in sents if HEDGE.search(s)) / n, 1),
        'firstperson': round(100 * sum(1 for s in sents if FIRST.search(s)) / n, 1),
        'contrast': round(100 * sum(1 for s in sents if CONTRAST.search(s)) / n, 1),
        'causal': round(100 * sum(1 for s in sents if CAUSAL.search(s)) / n, 1),
        'semi': round(100 * text.count(';') / n, 1),
        'colon': round(100 * text.count(':') / n, 1),
        'dash': round(100 * text.count('—') / n, 1),
        'top_first': first.most_common(12),
        'top_last': last.most_common(12),
        'start_the': round(100 * first['The'] / n, 1),
        'start_this': round(100 * sum(first[w] for w in ['This', 'These', 'That', 'Those']) / n, 1),
        'start_in': round(100 * sum(first[w] for w in ['In', 'At', 'For', 'By', 'With', 'From', 'On', 'As', 'During', 'Within', 'Across', 'Over', 'Under', 'After', 'Before', 'Since', 'Despite', 'Because']) / n, 1),
    }


if __name__ == '__main__':
    allp = []
    per = {}
    for b in GOOD:
        ps = [p['text'] for p in json.load(open(os.path.join(BASE, 'paras2', b + '.json'))) if 25 <= len(p['text'].split()) <= 380]
        per[b] = metrics(ps)
        allp += ps
    agg = metrics(allp)
    c2 = metrics(md_paras(os.path.join(BASE, '..', 'C2_voice.md')))
    a2 = metrics(md_paras(os.path.join(BASE, '..', 'A2_natural.md')))
    out = {'papers_aggregate': agg, 'per_paper': per, 'C2': c2, 'A2': a2}
    json.dump(out, open(os.path.join(BASE, 'metrics2.json'), 'w'), indent=1)
    keys = ['paras', 'words', 'pmed', 'p25', 'p75', 'sents', 'smed', 'smean', 'pct_lt12', 'pct_gt35', 'num', 'cite', 'hedge', 'firstperson', 'contrast', 'causal', 'semi', 'colon', 'dash', 'start_the', 'start_this', 'start_in']
    print('metric'.ljust(12), 'papers'.rjust(8), 'C2'.rjust(7), 'A2'.rjust(7))
    for k in keys:
        print(k.ljust(12), str(agg[k]).rjust(8), str(c2[k]).rjust(7), str(a2[k]).rjust(7))
    print('\nPAPERS first', agg['top_first'])
    print('PAPERS last', agg['top_last'])
    print('C2 first', c2['top_first'])
    print('C2 last', c2['top_last'])
    print('\nPER PAPER medp / smed / cite / num / fp / startIn')
    for b, m in per.items():
        print(b, m['paras'], m['words'], m['pmed'], m['smed'], m['cite'], m['num'], m['firstperson'], m['start_in'])
