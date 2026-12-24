"""Downloads the Core ML models listed in models.json and checks every byte.

Files that are already there and correct are left alone. Uses only what comes
with Python, so there is nothing to install.
"""

import concurrent.futures
import hashlib
import json
import pathlib
import sys
import urllib.request

here = pathlib.Path(__file__).parent
listing = json.loads((here / "models.json").read_text())
folder = pathlib.Path(sys.argv[1])
address = f"https://huggingface.co/{listing['repo']}/resolve/{listing['revision']}"


def fetch(entry):
    path, size, digest = entry
    target = folder / path
    if target.exists() and target.stat().st_size == size:
        if hashlib.sha256(target.read_bytes()).hexdigest() == digest:
            return 0
    with urllib.request.urlopen(f"{address}/{path}", timeout=120) as answer:
        data = answer.read()
    if hashlib.sha256(data).hexdigest() != digest:
        raise SystemExit(f"{path} is not the file that was expected")
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(data)
    return 1


with concurrent.futures.ThreadPoolExecutor(8) as pool:
    fetched = sum(pool.map(fetch, listing["files"]))
if fetched or not (folder / "done").exists():
    (folder / "done").write_text(listing["revision"])
print(f"Models: {len(listing['files'])} files, {fetched} downloaded")
