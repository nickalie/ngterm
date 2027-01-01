# prints each failed test of a result bundle with its arguments and messages: failed.py <bundle>
import json, subprocess, sys

def walk(node, path):
    path = path + [node.get("name", "")]
    if node.get("nodeType") == "Failure Message":
        print("FAILED", " > ".join(path[-4:]))
    for child in node.get("children", []):
        walk(child, path)

out = subprocess.run(["xcrun", "xcresulttool", "get", "test-results", "tests", "--path", sys.argv[1]],
                     capture_output=True, text=True)
if out.returncode:
    print(out.stderr)
else:
    for node in json.loads(out.stdout)["testNodes"]:
        walk(node, [])
