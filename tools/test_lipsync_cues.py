"""Offline tests. No audio device or Rhubarb installation required."""

import contextlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import wave

_spec = importlib.util.spec_from_file_location(
    "generate_lipsync_cues", Path(__file__).with_name("generate_lipsync_cues.py")
)
gen = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(gen)


def document(**fields):
    return json.dumps({
        "metadata": {"soundFile": "日本語.wav", "duration": 1},
        "mouthCues": [{"start": 0, "end": 1, "value": "D"}],
        **fields,
    }, ensure_ascii=False).encode()


class BinaryResolution(unittest.TestCase):
    def test_bare_binary_skips_working_directory(self):
        # Exercise the real platform resolver with inert, executable files.
        with tempfile.TemporaryDirectory() as tmp, contextlib.chdir(tmp):
            cwd = Path.cwd()
            trusted = cwd / "tools"
            trusted.mkdir()
            name = "rhubarb.exe" if os.name == "nt" else "rhubarb"
            for folder in (cwd, trusted):
                (folder / name).touch(mode=0o755)
            previous = os.environ.get("PATH")
            try:
                os.environ["PATH"] = os.pathsep.join(["", ".", str(cwd), "tools/..", ""])
                self.assertIsNone(gen.resolve_binary("rhubarb"))
                os.environ["PATH"] += os.pathsep + str(trusted)
                self.assertIsNone(gen.resolve_binary(""))
                self.assertTrue(Path(gen.resolve_binary("rhubarb")).samefile(trusted / name))
                self.assertTrue(Path(gen.resolve_binary(str(cwd / name))).samefile(cwd / name))
            finally:
                if previous is None:
                    del os.environ["PATH"]
                else:
                    os.environ["PATH"] = previous


class LipSyncCues(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.audio = self.root / "日本語 voice.wav"
        with wave.open(str(self.audio), "wb") as wav:
            wav.setparams((1, 2, 16000, 0, "NONE", ""))
            wav.writeframes(bytes(32000))
        self.out = self.root / "line.json"
        self.binary = self.root / "external tool.exe"
        self.binary.touch()
        self.which = self.enterContext(patch.object(gen, "resolve_binary", return_value=str(self.binary)))
        self.run = self.enterContext(patch.object(gen.subprocess, "run", side_effect=self.emit))
        self.data = document()
        self.code = 0

    def emit(self, command, *, stdout, stderr, stdin, timeout):
        self.assertEqual(stdin, subprocess.DEVNULL)
        self.assertGreater(timeout, 0)
        stdout.write(self.data)
        stderr.write("無効".encode() + b"\xff")
        return subprocess.CompletedProcess(command, self.code)

    def invoke(self, *extra):
        buffer = io.BytesIO()
        console = io.TextIOWrapper(buffer, encoding="cp1252", errors="strict")
        with contextlib.redirect_stdout(console), contextlib.redirect_stderr(console):
            result = gen.main([str(self.audio), "--out", str(self.out), *extra])
        console.flush()
        return result, buffer.getvalue().decode("cp1252")

    def test_wav_command_and_utf8_output(self):
        with patch.dict(os.environ, RHUBARB_BIN="from-env"):
            self.assertEqual(self.invoke("--rhubarb-bin", "explicit")[0], 0)
        self.which.assert_called_once_with("explicit")
        self.assertEqual(self.run.call_args.args[0],
                         [str(self.binary), "-f", "json", str(self.audio.resolve())])
        self.assertEqual(self.out.read_bytes(), self.data)
        self.assertEqual(self.audio.stat().st_size, 32044)

    def test_ogg_vorbis_and_env(self):
        self.audio = self.root / "clip.OGG"
        self.audio.write_bytes(b"OggS" + bytes(22) + b"\x01\x1e\x01vorbis" + bytes(23))
        with patch.dict(os.environ, RHUBARB_BIN="from-env"):
            self.assertEqual(self.invoke()[0], 0)
        self.which.assert_called_once_with("from-env")

    def test_missing_binary_and_cp1252_paths(self):
        self.which.return_value = None
        code, message = self.invoke()
        self.assertEqual(code, 1)
        self.assertIn("RHUBARB_BIN", message)
        self.audio.unlink()
        self.assertEqual(self.invoke()[0], 1)
        self.run.assert_not_called()
        self.assertFalse(self.out.exists())

    def test_reject_header_mismatch_and_unsafe_output(self):
        self.out = self.audio
        self.assertEqual(self.invoke()[0], 1)
        self.out = self.root / "track.json"
        for suffix, data in [(".wav", b"OggS"), (".ogg", b"OggS" + bytes(30)),
                             (".txt", b"RIFF1234WAVE!")]:
            self.audio = self.root / ("invalid" + suffix)
            self.audio.write_bytes(data)
            self.assertEqual(self.invoke()[0], 1)
        self.run.assert_not_called()

    def test_missing_output_parent_stops_before_launch(self):
        for parent in [self.root / "missing", self.audio]:
            self.out = parent / "line.json"
            code, message = self.invoke()
            self.assertEqual(code, 1)
            self.assertIn("output directory", message)
        self.run.assert_not_called()

    def test_nonfinite_numbers_rejected_even_in_extra_fields(self):
        for token in [b"1e400", b"-1e400", b"NaN", b"Infinity", b"-Infinity"]:
            self.data = document(extra="token").replace(b'"token"', token)
            with self.subTest(token=token):
                self.assertEqual(self.invoke()[0], 1)
                self.assertFalse(self.out.exists())

    def test_reject_batch_shims_and_audio_alias(self):
        self.which.return_value = str(self.root / "rhubarb.CMD")
        self.assertEqual(self.invoke()[0], 1)
        self.which.return_value = str(self.binary)
        self.out.hardlink_to(self.audio)
        self.assertEqual(self.invoke()[0], 1)
        self.run.assert_not_called()

    def test_failed_replace_keeps_previous_output(self):
        self.out.write_bytes(b"previous")
        files = set(self.root.iterdir())
        with patch.object(Path, "replace", side_effect=PermissionError("locked")):
            self.assertEqual(self.invoke()[0], 1)
        self.assertEqual(self.out.read_bytes(), b"previous")
        self.assertEqual(set(self.root.iterdir()), files)

    def test_failed_cli_and_timeout_keep_previous_output(self):
        self.out.write_bytes(b"previous")
        self.code = 2
        code, message = self.invoke()
        self.assertEqual(code, 1)
        self.assertIn("exited 2", message)
        self.run.side_effect = subprocess.TimeoutExpired(["日本語"], 120)
        self.assertEqual(self.invoke()[0], 1)
        self.run.side_effect = FileNotFoundError("日本語")
        self.assertEqual(self.invoke()[0], 1)
        self.assertEqual(self.out.read_bytes(), b"previous")

    def test_invalid_json_never_published(self):
        self.out.write_bytes(b"previous")
        for self.data in [b"\xff", b"{", b"[]", b"{}", b" " * (gen.MAX_BYTES + 1),
                          document(extra=float("nan")),
                          document(metadata={}), document(metadata={"duration": False}),
                          document(metadata={"duration": 1, "soundFile": []}),
                          document(mouthCues={}), document(mouthCues=[None])]:
            self.assertEqual(self.invoke()[0], 1)
            self.assertEqual(self.out.read_bytes(), b"previous")

    def test_validation_rejects_invalid_symbols_times_and_overlaps(self):
        cue = {"start": 0, "end": 0.5, "value": "A"}
        for change in [{"start": -1}, {"end": 2}, {"start": True}, {"end": "1"},
                       {"start": 0.6}, {"end": float("inf")}, {"end": float("nan")},
                       {"value": "AB"}, {"value": "Z"}, {"value": []}]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                gen.validate(document(mouthCues=[cue | change]))
        with self.assertRaises(ValueError):
            gen.validate(document(mouthCues=[cue, cue]))

    def test_shape_and_count_boundaries(self):
        for symbol in "ABCDEFGHX":
            gen.validate(document(mouthCues=[{"start": 0, "end": 1, "value": symbol}]))
        zero = {"start": 0, "end": 0, "value": "X"}
        gen.validate(document(mouthCues=[zero] * gen.MAX_CUES))
        with self.assertRaises(ValueError):
            gen.validate(document(mouthCues=[zero] * (gen.MAX_CUES + 1)))


if __name__ == "__main__":
    unittest.main()
