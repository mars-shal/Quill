import json, re, os, statistics, collections, sys
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from metrics2 import split_sentences, md_paras, GOOD, BASE

CITEPAREN = re.compile(r'\s*\((?:[^()]*?(?:19|20)\d\d[^()]*?)\)')
BRACKET = re.compile(r'\s*\[\d+(?:[–,-]\d+)?\]')


def strip_cites(s):
    s = CITEPAREN.sub('', s)
    s = BRACKET.sub('', s)
    return s.strip()


def para_openings(paras):
    firsts = []
    for p in paras:
        s = split_sentences(p)
        if s:
            firsts.append(s[0])
    toks = collections.Counter()
    backref = 0
    for s in firsts:
        w = re.findall(r"[A-Za-zÀ-ÿ'’-]+", s)
        if w:
            toks[w[0]] += 1
        if re.match(r'^(This|These|Such|It|They|That|Those|Here|Its)\b', s):
            backref += 1
    return {
        'n': len(firsts),
        'first_tokens': toks.most_common(15),
        'backref_pct': round(100 * backref / max(len(firsts), 1), 1),
        'median_first_sentence': statistics.median([len(s.split()) for s in firsts]) if firsts else 0,
    }


def endings(paras):
    sents = split_sentences(' '.join(paras))
    last = collections.Counter()
    ends_cite = 0
    ends_num = 0
    for s in sents:
        if re.search(r'\((?:[^()]*?(?:19|20)\d\d[^()]*?)\)\s*[.!?]?$', s) or re.search(r'\[\d+\]\s*[.!?]?$', s):
            ends_cite += 1
        clean = strip_cites(s).rstrip(' .!?')
        w = re.findall(r"[A-Za-zÀ-ÿ'’.-]+", clean)
        if w:
            last[w[-1].lower()] += 1
        if re.search(r'\d\s*(%|°C|C|m|mm|cm|kg|kWh|MJ|W/m2|years?|days?)\s*[.!?]?$', s):
            ends_num += 1
    return {
        'last': last.most_common(18),
        'ends_cite_pct': round(100 * ends_cite / len(sents), 1),
        'ends_num_pct': round(100 * ends_num / len(sents), 1),
    }


if __name__ == '__main__':
    allp = []
    for b in GOOD:
        allp += [p['text'] for p in json.load(open(os.path.join(BASE, 'paras2', b + '.json'))) if 25 <= len(p['text'].split()) <= 380]
    c2 = md_paras(os.path.join(BASE, '..', 'C2_voice.md'))
    a2 = md_paras(os.path.join(BASE, '..', 'A2_natural.md'))
    out = {}
    for name, ps in [('papers', allp), ('C2', c2), ('A2', a2)]:
        out[name] = {'openings': para_openings(ps), 'endings': endings(ps)}
        print('====', name)
        print('openings', out[name]['openings'])
        print('endings', out[name]['endings'])
    json.dump(out, open(os.path.join(BASE, 'para_edges.json'), 'w'), indent=1)
