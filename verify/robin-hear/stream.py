import json
from pathlib import Path
import select
import struct
import subprocess
import sys
import unittest

STUB, EXECUTABLE, HOME = sys.argv[1:]
sys.argv[1:] = []
MODEL = str(Path(HOME) / "absent model")
OPTIONS = ["--model", MODEL, "--language", "en", "--mode", "clean"]
READY = b'{"ready":true}\n'
MAX_BYTES = 35 * 16_000 * 2
ENV = {"HOME": HOME, "TMPDIR": HOME}


def frame(*samples):
    pcm = struct.pack(f"<{len(samples)}h", *samples)
    return struct.pack("<I", len(pcm)) + pcm


class StreamTests(unittest.TestCase):
    def run_helper(self, data, args=OPTIONS, executable=STUB):
        return subprocess.run(
            [executable, *args], input=data, capture_output=True, env=ENV, timeout=5
        )

    def test_warm_process_flushes_each_reply_before_eof(self):
        args = ["--mode", "verbatim", "--language", "ja", "--model", MODEL]
        with subprocess.Popen(
            [STUB, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.PIPE, env=ENV, bufsize=0,
        ) as child:
            self.addCleanup(child.kill)

            def reply():
                ready, _, _ = select.select([child.stdout], [], [], 3)
                self.assertTrue(ready, "helper did not flush while stdin was still open")
                line = child.stdout.readline()
                self.assertTrue(line.endswith(b"\n"))
                return json.loads(line)

            try:
                self.assertEqual(reply(), {"ready": True})
                payload = frame(258, -5)
                child.stdin.write(payload[:2])
                child.stdin.write(payload[2:5])
                child.stdin.write(payload[5:])
                self.assertEqual(reply(), {"text": "ja/verbatim\n2:258:-5"})
                child.stdin.write(frame(-32768, 4))
                self.assertTrue(
                    reply() == {"error": "transcription_failed"},
                    "recognition failure did not use the fixed error response",
                )
                child.stdin.write(frame(255, -257, 32767))
                self.assertEqual(reply(), {"text": "ja/verbatim\n3:255:32767"})
                child.stdin.close()
                self.assertEqual(child.wait(timeout=3), 0)
                self.assertEqual(child.stdout.read(), b"")
                self.assertEqual(child.stderr.read(), b"")
            finally:
                if child.poll() is None:
                    child.kill()

    def test_eof_and_maximum_frame(self):
        empty = self.run_helper(b"")
        self.assertEqual((empty.returncode, empty.stdout, empty.stderr), (0, READY, b""))
        pcm = struct.pack("<h", 1234) + bytes(MAX_BYTES - 4) + struct.pack("<h", -6789)
        result = self.run_helper(struct.pack("<I", len(pcm)) + pcm)
        expected = [{"ready": True}, {"text": "en/clean\n560000:1234:-6789"}]
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stderr, b"")
        self.assertEqual([json.loads(line) for line in result.stdout.splitlines()], expected)
        self.assertTrue(result.stdout.endswith(b"\n"))

    def test_rejects_bad_frames_without_adopting_trailing_bytes(self):
        # Check after valid output as well as at the start of a stream.
        good_frame = frame(42)
        good_reply = {"text": "en/clean\n1:42:42"}
        invalid = {
            "zero": struct.pack("<I", 0) + good_frame,
            "odd": struct.pack("<I", 1) + b"\x00" + good_frame,
            "oversized": struct.pack("<I", MAX_BYTES + 2) + good_frame,
            "maximum uint32": b"\xff" * 4,
            "short header": b"\x02\x00\x00",
            "short payload": struct.pack("<I", 4) + b"\x00\x00",
            "missing payload": struct.pack("<I", 2),
        }
        for label, suffix in invalid.items():
            for prefix, expected in [(b"", []), (good_frame, [good_reply])]:
                with self.subTest(kind=label, after_success=bool(prefix)):
                    result = self.run_helper(prefix + suffix)
                    self.assertEqual((result.returncode, result.stderr), (65, b""))
                    self.assertEqual(
                        [json.loads(line) for line in result.stdout.splitlines()],
                        [{"ready": True}, *expected],
                    )

    def test_real_executable_refuses_startup_without_emitting_readiness(self):
        for args in (
            [],
            ["--model", "relative", *OPTIONS[2:]],
            [*OPTIONS[:3], "unsupported", *OPTIONS[4:]],
            [*OPTIONS[:5], "unsupported"],
            [*OPTIONS, "--language", "en"],
            [*OPTIONS, "--unknown", "value"],
        ):
            with self.subTest(kind="usage", count=len(args)):
                result = self.run_helper(frame(42), args, EXECUTABLE)
                self.assertEqual((result.returncode, result.stdout, result.stderr), (64, b"", b""))
        result = self.run_helper(b"", OPTIONS, EXECUTABLE)
        self.assertEqual((result.returncode, result.stdout, result.stderr), (70, b"", b""))


if __name__ == "__main__":
    unittest.main()
