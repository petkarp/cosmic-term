"""Display a PNG or a sample color chart using Kitty's direct transfer mode."""

import base64
from pathlib import Path
import sys


def display(options, data):
    encoded = base64.b64encode(data)
    for start in range(0, len(encoded), 4096):
        chunk = encoded[start:start + 4096]
        more = int(start + len(chunk) < len(encoded))
        controls = f"a=T,q=2,{options}," if start == 0 else ""
        sys.stdout.buffer.write(
            f"\033_G{controls}m={more};".encode() + chunk + b"\033\\"
        )
    sys.stdout.buffer.write(b"\r\n")
    sys.stdout.buffer.flush()


if __name__ == "__main__":
    if len(sys.argv) > 1:
        png = Path(sys.argv[1]).read_bytes()
        if not png.startswith(b"\x89PNG\r\n\x1a\n"):
            sys.exit("Expected a PNG file")
        display("f=100", png)
    else:
        chart = bytes(
            channel
            for y in range(128)
            for x in range(256)
            for channel in (255 - x, 2 * y, x)
        )
        display("f=24,s=256,v=128", chart)
