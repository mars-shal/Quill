import json, re, statistics, sys, glob, os
import pdfplumber

HEAD_RE = re.compile(r'^(\d+(\.\d+)*\.?\s+\S|Abstract\b|ABSTRACT\b|Introduction\b|INTRODUCTION\b|Conclusions?\b|References\b|REFERENCES\b|Acknowledg)')
END_PUNCT = ('.', '?', '!', ':')


def clean_line(t):
    t = t.replace('\u00ad', '')
    t = re.sub(r'\s+', ' ', t).strip()
    return t


def page_paragraphs(page):
    W, H = page.width, page.height
    lines = []
    for l in page.extract_text_lines():
        t = clean_line(l['text'])
        if not t:
            continue
        if l['top'] < 38 or l['bottom'] > H - 34:
            continue
        lines.append({'t': t, 'x0': l['x0'], 'x1': l['x1'], 'top': l['top'],
                      'bottom': l['bottom'], 'size': l.get('size', 0)})
    if not lines:
        return []
    # split full-width lines (title/abstract headers) from column lines
    mid = W / 2
    cols = {'L': [], 'R': [], 'F': []}
    for l in lines:
        if l['x1'] - l['x0'] > 0.72 * W:
            cols['F'].append(l)
        elif (l['x0'] + l['x1']) / 2 < mid:
            cols['L'].append(l)
        else:
            cols['R'].append(l)
    order = ['F', 'L', 'R'] if len(cols['F']) > 3 else ['L', 'R', 'F']

    paras = []
    for cname in order:
        cl = sorted(cols[cname], key=lambda z: z['top'])
        if not cl:
            continue
        gaps = [b['top'] - a['bottom'] for a, b in zip(cl, cl[1:]) if b['top'] > a['bottom']]
        med = statistics.median(gaps) if gaps else 10
        base = min(l['x0'] for l in cl)
        cur = None
        prev = None
        for l in cl:
            new = False
            if cur is None:
                new = True
            else:
                gap = l['top'] - prev['bottom']
                indent = l['x0'] - base
                if gap > max(med * 1.45, med + 4):
                    new = True
                elif indent > 5 and gap > med * 0.8:
                    new = True
                elif prev['t'].endswith(END_PUNCT) and len(prev['t'].split()) < 9:
                    new = True  # short last line
                elif HEAD_RE.match(l['t']) and len(l['t'].split()) <= 14:
                    new = True
            if new:
                if cur:
                    paras.append(cur)
                cur = {'text': l['t'], 'x0': l['x0'], 'top': l['top'], 'col': cname}
            else:
                sep = '' if cur['text'].endswith('-') and not cur['text'].endswith('--') else ' '
                seg = l['t']
                if sep == '':
                    cur['text'] = cur['text'][:-1] + seg
                else:
                    cur['text'] += ' ' + seg
            prev = l
        if cur:
            paras.append(cur)
    return paras


def is_heading(p):
    t = p['text']
    w = t.split()
    if len(w) > 16:
        return False
    if t.endswith('.') and len(w) > 6:
        return False
    if HEAD_RE.match(t):
        return True
    letters = [c for c in t if c.isalpha()]
    if letters and sum(c.isupper() for c in letters) / len(letters) > 0.6:
        return True
    return False


def extract(pdf):
    out = []
    with pdfplumber.open(pdf) as doc:
        for pi, page in enumerate(doc.pages):
            for p in page_paragraphs(page):
                p['page'] = pi + 1
                p['heading'] = is_heading(p)
                out.append(p)
    # cut references / acknowledgements
    cut = len(out)
    for i, p in enumerate(out):
        t = p['text'].strip()
        if re.match(r'^(References|REFERENCES|Bibliography|Acknowledg(e)?ments?)\b', t) and p['heading']:
            cut = i
            break
    return out[:cut]


if __name__ == '__main__':
    os.makedirs(sys.argv[1], exist_ok=True)
    for pdf in sorted(glob.glob(sys.argv[2] + '/p*.pdf')):
        b = os.path.basename(pdf)[:-4]
        ps = extract(pdf)
        with open(f"{sys.argv[1]}/{b}.json", 'w') as f:
            json.dump(ps, f, indent=1)
        prose = [p for p in ps if not p['heading'] and len(p['text'].split()) >= 25]
        wc = [len(p['text'].split()) for p in prose]
        print(b, 'paras', len(ps), 'prose', len(prose), 'words', sum(wc),
              'med', statistics.median(wc) if wc else 0, 'max', max(wc) if wc else 0)
