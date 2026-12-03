import json, re, glob, os, statistics, collections
import pdfplumber

BASE = os.path.dirname(os.path.abspath(__file__))
HEAD = re.compile(r'^(\d+(\.\d+)*\.?\s+[A-Z]|[A-Z][A-Z\s]{4,}$|Abstract|ABSTRACT|Introduction|INTRODUCTION|Conclusions?|References|REFERENCES|Acknowledg)')
BAD = re.compile(r'^(Fig\.|Figure|Table|https?:|©|Received|Available online|Contents lists|Journal homepage|E-mail|\* Corresponding|•|-\s|www\.|Vol\.|DOI|ISSN)', re.I)


def clean(t):
    t = t.replace('\u00ad', '').replace('\ufb01', 'fi').replace('\ufb02', 'fl')
    t = re.sub(r'\s+', ' ', t).strip()
    return t


GUTTERS = {'p01': 0.502, 'p03': 0.503, 'p04': 0.534, 'p05': 0.474, 'p07': 0.494, 'p10': 0.534}


def col_gutter(page, b=''):
    if b in GUTTERS:
        bx0, _, bx1, _ = page.bbox
        return bx0 + (bx1 - bx0) * GUTTERS[b]
    words = [w for w in page.extract_words() if 40 < w['top'] < page.height - 40]
    if len(words) < 40:
        return None
    bx0, _, bx1, _ = page.bbox
    W = bx1 - bx0
    step = 2
    nb = int(W / step) + 1
    cover = [0] * nb
    for w in words:
        a = max(0, int((w['x0'] - bx0) / step))
        b2 = min(nb - 1, int((w['x1'] - bx0) / step))
        for i in range(a, b2 + 1):
            cover[i] += 1
    lo, hi = int(0.3 * W / step), int(0.72 * W / step)
    best, run, start, best_start = 0, 0, None, None
    for i in range(lo, hi):
        if cover[i] == 0:
            if run == 0:
                start = i
            run += 1
            if run > best:
                best, best_start = run, start
        else:
            run = 0
    if best * step >= 8:
        return bx0 + (best_start + best / 2) * step
    return None


def lines_for(page, box):
    crop = page.crop(box)
    out = []
    for l in crop.extract_text_lines():
        t = clean(l['text'])
        if not t or l['top'] < 36 or l['bottom'] > page.height - 34:
            continue
        out.append({'t': t, 'x0': l['x0'], 'x1': l['x1'], 'top': l['top'], 'bottom': l['bottom']})
    return out


def group(lines):
    if not lines:
        return []
    lines = sorted(lines, key=lambda z: z['top'])
    gaps = [b['top'] - a['bottom'] for a, b in zip(lines, lines[1:]) if b['top'] > a['bottom']]
    pitch = statistics.median(gaps) if gaps else 10
    base = min(l['x0'] for l in lines)
    paras, cur, prev = [], None, None
    for l in lines:
        new = cur is None
        if not new:
            gap = l['top'] - prev['bottom']
            indent = l['x0'] - base
            if gap > max(pitch * 1.55, pitch + 4.5):
                new = True
            elif indent > 5 and gap > pitch * 0.7:
                new = True
            elif prev['t'].endswith(('.', '?', '!', ':')) and len(prev['t'].split()) < 8 and gap > pitch * 0.9:
                new = True
            elif HEAD.match(l['t']) and len(l['t'].split()) <= 14:
                new = True
        if new:
            if cur:
                paras.append(cur)
            cur = {'text': l['t'], 'x0': l['x0']}
        else:
            if cur['text'].endswith('-') and not cur['text'].endswith('--'):
                cur['text'] = cur['text'][:-1] + l['t']
            else:
                cur['text'] += ' ' + l['t']
        prev = l
    if cur:
        paras.append(cur)
    return paras


def extract(pdf):
    out = []
    with pdfplumber.open(pdf) as doc:
        for page in doc.pages:
            bx0, btop, bx1, bbot = page.bbox
            W, H = bx1 - bx0, bbot - btop
            g = col_gutter(page, os.path.basename(pdf)[:-4])
            boxes = ([(bx0, btop, bx1, bbot)] if g is None
                     else [(bx0, btop, g - 4, bbot), (g + 4, btop, bx1, bbot)])
            for box in boxes:
                for p in group(lines_for(page, box)):
                    p['page'] = page.page_number
                    out.append(p)
    # locate start (Introduction) and end (References)
    start = 0
    for i, p in enumerate(out):
        if re.match(r'^(\d+\.?\s*)?(Introduction|INTRODUCTION)\b', p['text']) and len(p['text'].split()) <= 6:
            start = i + 1
            break
    end = len(out)
    for i, p in enumerate(out[start:], start):
        t = p['text']
        if re.match(r'^(References|REFERENCES|Bibliography|Acknowledg(e)?ments?)\b', t) and len(t.split()) <= 8:
            end = i
            break
    return [p for p in out[start:end] if not BAD.match(p['text'])]


def is_heading(p):
    t = p['text']
    w = t.split()
    if len(w) > 16:
        return False
    if HEAD.match(t) and (len(w) <= 10 or t.endswith('.')):
        return True
    letters = [c for c in t if c.isalpha()]
    if letters and len(w) <= 10 and sum(c.isupper() for c in letters) / len(letters) > 0.55:
        return True
    return False


def usable(p):
    t = p['text']
    if is_heading(p):
        return False
    if len(t.split()) < 25:
        return False
    digits = sum(c.isdigit() for c in t) / max(len(t), 1)
    if digits > 0.07:
        return False
    if t.count('•') or re.search(r'\b(Figure|Table) \d', t):
        return False
    words = t.split()
    # duplicated adjacent content (bad text layers)
    joined = ' '.join(words)
    if re.search(r'\b(\w{4,})\s+\1\b', joined, re.I):
        return False
    return True


if __name__ == '__main__':
    os.makedirs(os.path.join(BASE, 'paras2'), exist_ok=True)
    for pdf in sorted(glob.glob(os.path.join(BASE, 'pdf', 'p*.pdf'))):
        b = os.path.basename(pdf)[:-4]
        ps = extract(pdf)
        clean_ps = []
        for p in ps:
            if usable(p):
                p['heading'] = False
                clean_ps.append(p)
            else:
                p['heading'] = is_heading(p)
        # merge continuations
        merged = []
        for p in clean_ps:
            t = p['text']
            if merged and not re.search(r'[.!?)]$', merged[-1]['text']) and len(merged[-1]['text'].split()) + len(t.split()) < 420:
                merged[-1]['text'] += ' ' + t
            else:
                merged.append(p)
        json.dump(merged, open(os.path.join(BASE, 'paras2', b + '.json'), 'w'), indent=1)
        wc = [len(p['text'].split()) for p in merged]
        print(b, 'paras', len(merged), 'words', sum(wc), 'med', statistics.median(wc) if wc else 0)
