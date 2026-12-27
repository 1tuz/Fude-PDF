"""Download only missing public PDF fixtures, checking their pinned SHA-256."""
import hashlib
import json
from pathlib import Path
from urllib.request import urlopen

folder = Path(__file__).resolve().parent / "fixtures"
for item in json.loads((folder / "manifest.json").read_text())["files"]:
    path = folder / item["name"]
    if path.exists():
        data = path.read_bytes()
    else:
        source = item["source"]
        if not source.startswith("https://"):
            raise ValueError(f"Missing generated fixture: {path.name}")
        print(f"Downloading {path.name}")
        with urlopen(source, timeout=90) as response:
            data = response.read(item["size_bytes"] + 1)
    if hashlib.sha256(data).hexdigest() != item["sha256"]:
        raise ValueError(f"Unexpected content for {path.name}")
    if not path.exists():
        path.write_bytes(data)
print("All PDF fixtures verified")
