#!/usr/bin/env python3
"""Rifiuta un binario di release che contiene percorsi personali. Vedi docs/RELEASE.md.

Uso: python check_release_paths.py [--word NOME]... <file> [<file> ...]
Non stampa mai il valore trovato: solo il tipo e la posizione. Codice di uscita 0 = pulito, 1 = trovato qualcosa."""
import argparse
import getpass
import os
import re
import sys

SEP = rb"(?:\\+|/)"
GENERIC = [
    ("percorso di profilo Windows/macOS", rb"(?i)(?:[A-Z]:|/[a-z])?" + SEP + rb"Users" + SEP + rb"[A-Za-z0-9._-]+"),
    ("cartella home Linux", rb"/home/[a-z_][a-z0-9_-]*/"),
    ("registro cargo sotto /root", rb"/root/\.cargo/"),
]


def patterns(words):
    found = list(GENERIC)
    home = os.path.expanduser("~")
    for label, value in [("nome utente", w) for w in words] + [("cartella del profilo", home)]:
        parts = [re.escape(p.encode()) for p in re.split(r"[\\/]+", value) if p]
        if parts and len(value) >= 3:
            found.append((label, rb"(?i)" + SEP.join(parts)))
    return found


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--word", action="append", default=[], help="altro nome da cercare (ripetibile)")
    ap.add_argument("files", nargs="+")
    a = ap.parse_args()
    rules = patterns(a.word + [getpass.getuser()])
    bad = False
    for path in a.files:
        data = open(path, "rb").read()
        # testo ASCII e, per le stringhe Windows, UTF-16LE ridotto ad ASCII (due allineamenti)
        views = [("ascii", data)]
        for start in (0, 1):
            views.append(("utf-16", data[start:].decode("utf-16-le", "ignore").encode("ascii", "replace")))
        hits = []
        for encoding, blob in views:
            for label, rx in rules:
                m = list(re.finditer(rx, blob))
                if m:
                    hits.append(f"{label}: {len(m)} riscontri ({encoding}, primo alla posizione {m[0].start()})")
        if hits:
            bad = True
            print(f"RIFIUTATO {path}")
            for h in hits:
                print("   " + h)
        else:
            print(f"pulito    {path}")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
