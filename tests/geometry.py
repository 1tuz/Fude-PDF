"""Generate a real PDF for the WebKit editor, then remove the input."""
from pathlib import Path
import subprocess
from roundtrip_signatures import fixture

web = Path(__file__).resolve().parents[1] / 'web'
path = web / 'test-out/crop.pdf'
path.parent.mkdir(exist_ok=True)
try:
    fixture(path)
    subprocess.run(['./.webkit-check', '1440', '5173', 'geometry'], cwd=web, check=True)
finally:
    path.unlink(missing_ok=True)
