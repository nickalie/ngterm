"""PROBE 2940: counts of a rounds file, and each failed round."""

import collections
import json
import sys

count = collections.Counter()
bad = []
for line in open(sys.argv[1], encoding="utf-8"):
    record = json.loads(line)
    count[record["case"], record["ok"]] += 1
    if not record["ok"]:
        bad.append(record)
for case in dict.fromkeys(case for case, _ in count):
    print(f"{case:18} rounds {count[case, True] + count[case, False]:4} failed {count[case, False]}")
for record in bad:
    print("--", record["case"], record["round"], record.get("start"), record["error"][:400].replace("\n", " "))
    print("   ", json.dumps(record["logs"])[:1500])
