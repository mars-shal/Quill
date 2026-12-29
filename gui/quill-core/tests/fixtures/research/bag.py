"""The embedder the research fixtures share with the Rust tests: counts of FNV-1a
hashed words in 512 buckets, cosine mapped to 0..1 like `Embedder.similarity`."""

import math
import re

DIMS = 512


def vector(text):
    out = [0.0] * DIMS
    for token in re.findall(r"[a-z0-9]+", text.lower()):
        h = 2166136261
        for byte in token.encode():
            h = ((h ^ byte) * 16777619) & 0xFFFFFFFF
        out[h % DIMS] += 1.0
    return out


class BagEmbedder:
    """`Embedder`'s two methods, over hashed word counts."""

    def embed_one(self, text):
        if not text.strip():
            raise ValueError("nothing to embed: the text is blank")
        return vector(text)

    def similarity(self, a, b):
        dot = sum(x * y for x, y in zip(a, b))
        na, nb = math.sqrt(sum(x * x for x in a)), math.sqrt(sum(y * y for y in b))
        cosine = 0.0 if na == 0 or nb == 0 else max(-1.0, min(1.0, dot / (na * nb)))
        return (cosine + 1) / 2
