import re, json, math, random, sys

blocks = [f"/home/ubuntu/exp08_sprt/blocks/block_{i:04d}/block.pgn" for i in range(10)]

pair_points = []  # list of nuova points per opening-pair (0,0.5,1,1.5,2), one per (block,round)
all_outcomes = []  # list of individual game outcomes (1,0.5,0) for nuova, for classic CI

for bi, path in enumerate(blocks):
    pgn = open(path, encoding="utf-8", errors="replace").read()
    games = [g for g in re.split(r"\n\n(?=\[Event )", pgn.strip()) if g.strip()]
    by_round = {}
    for g in games:
        white_m = re.search(r'\[White "([^"]+)"\]', g)
        res_m = re.search(r'\[Result "([^"]+)"\]', g)
        round_m = re.search(r'\[Round "([^"]+)"\]', g)
        if not (white_m and res_m and round_m):
            continue
        white, res, rnd = white_m.group(1), res_m.group(1), round_m.group(1)
        if res == "1/2-1/2":
            pts = 0.5
        elif res in ("1-0", "0-1"):
            nuova_white = white == "nuova"
            nuova_won = (res == "1-0") == nuova_white
            pts = 1.0 if nuova_won else 0.0
        else:
            continue
        all_outcomes.append(pts)
        by_round.setdefault((bi, rnd), 0.0)
        by_round[(bi, rnd)] += pts
    for v in by_round.values():
        pair_points.append(v)

N = len(all_outcomes)
W = sum(1 for x in all_outcomes if x == 1.0)
D = sum(1 for x in all_outcomes if x == 0.5)
L = sum(1 for x in all_outcomes if x == 0.0)
score = sum(all_outcomes) / N

def elo_from_score(p):
    p = min(max(p, 1e-9), 1 - 1e-9)
    return -400 * math.log10((1 - p) / p)

# classic trinomial normal-approx CI (per-game variance of the mean score)
var_per_game = (W*(1-score)**2 + D*(0.5-score)**2 + L*(0-score)**2) / N
se_score = math.sqrt(var_per_game / N)
z = 1.959963985
p_lo, p_hi = score - z*se_score, score + z*se_score
elo_pt = elo_from_score(score)
elo_lo_classic = elo_from_score(p_lo)
elo_hi_classic = elo_from_score(p_hi)

# bootstrap over opening-pairs (block,round), seed fissato
random.seed(20261201)
n_pairs = len(pair_points)
B = 20000
boot_elos = []
for _ in range(B):
    s = 0.0
    for _ in range(n_pairs):
        s += pair_points[random.randrange(n_pairs)]
    p = s / (n_pairs * 2.0)
    boot_elos.append(elo_from_score(p))
boot_elos.sort()
lo_idx = int(0.025 * B)
hi_idx = int(0.975 * B)
elo_lo_boot = boot_elos[lo_idx]
elo_hi_boot = boot_elos[hi_idx]

out = {
    "N_games": N, "W": W, "D": D, "L": L,
    "score": score, "draw_rate": D / N,
    "elo_point": elo_pt,
    "classic_CI95": [elo_lo_classic, elo_hi_classic],
    "n_opening_pairs": n_pairs,
    "bootstrap_CI95": [elo_lo_boot, elo_hi_boot],
    "bootstrap_B": B,
    "bootstrap_seed": 20261201,
}
print(json.dumps(out, indent=2))
