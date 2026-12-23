"""Generate a local Elnath voice sidecar with the external Rhubarb CLI."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

MAX_BYTES = 1 << 20
MAX_CUES = 8192
TIMEOUT_S = 120
SHAPES = tuple("ABCDEFGHX")


def check_audio(path: Path) -> None:
    if not path.is_file():
        raise ValueError(f"expected a local WAV or Ogg Vorbis file: {path}")
    # Check the container and codec signature here. Rhubarb decodes the stream.
    with path.open("rb") as stream:
        header = stream.read(290)
    if path.suffix.lower() == ".wav":
        if header[:4] == b"RIFF" and header[8:12] == b"WAVE" and len(header) > 12:
            return
    if path.suffix.lower() == ".ogg" and header.startswith(b"OggS\x00") and len(header) >= 27:
        segments = header[26]
        if segments and header[27 + segments:].startswith(b"\x01vorbis"):
            return
    raise ValueError("expected a WAV or Ogg Vorbis header matching the extension")


def seconds(value) -> float:
    if type(value) not in (int, float) or not math.isfinite(value) or value < 0:
        raise ValueError("expected finite non-negative seconds")
    return float(value)


def finite_float(token: str) -> float:
    value = float(token)
    if not math.isfinite(value):
        raise ValueError(f"non-finite JSON number {token}")
    return value


def validate(data: bytes) -> None:
    if len(data) > MAX_BYTES:
        raise ValueError("Rhubarb JSON exceeds 1 MiB")
    document = json.loads(data.decode("utf-8"), parse_constant=finite_float,
                          parse_float=finite_float)
    if not isinstance(document, dict) or not isinstance(document.get("metadata"), dict):
        raise ValueError("expected Rhubarb metadata")
    metadata = document["metadata"]
    duration = seconds(metadata.get("duration"))
    if not isinstance(metadata.get("soundFile", ""), str):
        raise ValueError("invalid soundFile")
    cues = document.get("mouthCues")
    if not isinstance(cues, list) or len(cues) > MAX_CUES:
        raise ValueError(f"expected at most {MAX_CUES} mouthCues")
    previous_end = 0.0
    for index, cue in enumerate(cues):
        if not isinstance(cue, dict) or cue.get("value") not in SHAPES:
            raise ValueError(f"unknown mouth shape at cue {index}")
        start, end = seconds(cue.get("start")), seconds(cue.get("end"))
        if not previous_end <= start <= end <= duration:
            raise ValueError(f"unordered, overlapping or out-of-duration cue {index}")
        previous_end = end


def resolve_binary(binary: str) -> str | None:
    if not binary:
        return None
    if os.path.dirname(binary):
        return shutil.which(binary)
    # A bare name can trigger implicit working-directory lookup on Windows.
    # Only give which() explicit paths, including for relative PATH entries.
    cwd = Path.cwd()
    for entry in os.environ.get("PATH", "").split(os.pathsep):
        if os.name == "nt":
            entry = entry.strip('"')
        if not entry:
            continue
        try:
            directory = Path(entry).resolve(strict=True)
            if not directory.is_dir() or directory.samefile(cwd):
                continue
        except (OSError, RuntimeError):
            continue
        candidate = directory / binary
        # Python 3.11 and earlier do not append PATHEXT for explicit paths.
        if os.name == "nt" and not candidate.suffix:
            candidate = candidate.with_suffix(".exe")
        executable = shutil.which(str(candidate))
        if executable:
            return executable
    return None


def generate(audio: Path, out: Path, binary: str) -> None:
    check_audio(audio)
    if not out.parent.is_dir():
        raise ValueError(f"expected an existing output directory: {out.parent}")
    if out.suffix.lower() != ".json" or out.is_symlink() or (out.exists() and out.samefile(audio)):
        raise ValueError("choose a separate .json output file")
    executable = resolve_binary(binary)
    if not executable:
        raise ValueError("Rhubarb not found. Set --rhubarb-bin or RHUBARB_BIN.")
    exe = Path(executable).absolute()
    if exe.suffix.lower() in (".bat", ".cmd") or (out.exists() and out.samefile(exe)):
        raise ValueError("use a native Rhubarb executable separate from the output")
    with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
        result = subprocess.run(
            [str(exe), "-f", "json", str(audio.resolve())],
            stdin=subprocess.DEVNULL, stdout=stdout, stderr=stderr, timeout=TIMEOUT_S,
        )
        if result.returncode:
            stderr.seek(0)
            reason = stderr.read(2048).decode("utf-8", errors="replace").strip()
            raise ValueError(f"Rhubarb exited {result.returncode}: {reason}")
        stdout.seek(0)
        data = stdout.read(MAX_BYTES + 1)
    validate(data)
    # Publish only a complete validated sidecar, even when replacing an old one.
    with tempfile.TemporaryDirectory(dir=out.parent) as folder:
        pending = Path(folder) / "cues.json"
        pending.write_bytes(data)
        pending.replace(out)


def main(argv=None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("audio", type=Path)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--rhubarb-bin", default=os.environ.get("RHUBARB_BIN", "rhubarb"))
    args = parser.parse_args(argv)
    try:
        generate(args.audio, args.out, args.rhubarb_bin)
    except (OSError, ValueError, OverflowError, RecursionError, subprocess.TimeoutExpired) as exc:
        print("Error: " + str(exc).encode("ascii", "backslashreplace").decode("ascii"),
              file=sys.stderr)
        return 1
    print("Wrote validated Rhubarb JSON.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
