import json, sys
for line in open(sys.argv[1], encoding="utf-8"):
    m = json.loads(line) if line.startswith("{") else {}
    if m.get("executable") and m.get("target", {}).get("name") == "ngterm_gpui":
        found = m["executable"]
print(found)
