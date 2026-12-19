"""Private compiler service. Never import, execute, or deserialize player code."""
import base64
import importlib.util
import json
import marshal
import os
import sys
import warnings
import zlib

tag = importlib.util.MAGIC_NUMBER.hex()
warnings.simplefilter("ignore")


def build(root, files):
    modules = {}
    for rel, encoded in files:
        source = base64.b64decode(encoded, validate=True)
        try:
            modules[rel] = compile(source, os.path.join(root, *rel.split("/")), "exec")
        except (SyntaxError, ValueError, OverflowError, RecursionError):
            # Preserve lazy errors, including an unused helper with bad syntax.
            continue
    if "main.py" not in modules:
        return ""
    blob = marshal.dumps(modules)
    if len(blob) > 512 * 1024:
        return ""
    result = base64.b64encode(zlib.compress(blob, 1)).decode("ascii")
    return tag + ":" + result if len(result) <= 128 * 1024 else ""


for line in sys.stdin:
    try:
        artifact = build(*json.loads(line))
    except Exception:
        artifact = ""
    print(artifact, flush=True)
